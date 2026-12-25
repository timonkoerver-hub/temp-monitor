//! Compute load on the strongest graphics card through Direct3D 11.
//!
//! The work is divided into numbered blocks. A block always gives the same checksum, no matter
//! how many blocks one dispatch covers. The length of a dispatch can therefore follow the speed
//! of the card at any time, and the reference stays valid.

use std::collections::VecDeque;
use std::ffi::{CStr, c_void};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_OUTOFMEMORY, HMODULE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCOMPILE_OPTIMIZATION_LEVEL3;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_WAS_STILL_DRAWING, IDXGIAdapter1, IDXGIDevice,
    IDXGIFactory1,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, PCSTR, Result as WinResult};

use crate::event::{Fault, Reason, Start};
use crate::run::{Report, prefer_this_thread};

/// Blocks with a reference of their own. A longer dispatch repeats them.
const BLOCKS: u32 = 1024;
/// With 64 threads per group a block takes about 0.2 ms on a very slow card.
const GROUPS_PER_BLOCK: u32 = 64;
/// Elements of 16 bytes. 128 MiB are more than the caches hold and the largest buffer that
/// every Direct3D 11 card must accept.
const SOURCE_LENGTH: u32 = 1 << 23;
const FILL_THREADS: u32 = 256;
const FILL_SLICE: u32 = SOURCE_LENGTH / 8;
/// The next dispatch waits in the queue, so the card has no gaps.
const IN_FLIGHT: usize = 2;

pub(crate) fn run(report: &Report) -> Result<(), Reason> {
    prefer_this_thread();
    let (adapter, name) = strongest_adapter()?;
    let mut card = Card::open(&adapter)?;
    report.started(Start::Gpu { name });
    let mut pace = Pace::new();
    let Some(reference) = reference(&mut card, &mut pace, report)? else { return Ok(()) };

    let mut queue = VecDeque::with_capacity(IN_FLIGHT);
    let mut first = 0;
    let mut last_end = Instant::now();
    while !report.stopped() {
        while queue.len() < IN_FLIGHT {
            queue.push_back(card.submit(first, pace.blocks));
            first = (first + pace.blocks) % BLOCKS;
        }
        let Some(job) = queue.pop_front() else { break };
        let Some(sums) = card.wait(&job, report)? else { break };
        let now = Instant::now();
        pace.adapt(now - last_end.max(job.submitted));
        last_end = now;
        if let Some(block) = wrong_block(&reference, &job, &sums) {
            report.error(Fault::Gpu { place: format!("block {block}") });
        }
        report.add(1);
    }
    Ok(())
}

/// Checksum per block, confirmed by a second calculation. `None` if the run was stopped.
fn reference(
    card: &mut Card,
    pace: &mut Pace,
    report: &Report,
) -> Result<Option<Vec<u32>>, Reason> {
    let mut previous = None;
    loop {
        let Some(sums) = all_blocks(card, pace, report)? else { return Ok(None) };
        if previous.as_ref() == Some(&sums) {
            return Ok(Some(sums));
        }
        if previous.replace(sums).is_some() {
            report.error(Fault::Gpu { place: "reference".to_owned() });
        }
    }
}

fn all_blocks(
    card: &mut Card,
    pace: &mut Pace,
    report: &Report,
) -> Result<Option<Vec<u32>>, Reason> {
    let mut all = Vec::with_capacity(BLOCKS as usize);
    while (all.len() as u32) < BLOCKS {
        let first = all.len() as u32;
        let job = card.submit(first, pace.blocks.min(BLOCKS - first));
        let Some(sums) = card.wait(&job, report)? else { return Ok(None) };
        pace.adapt(job.submitted.elapsed());
        report.add(1);
        all.extend_from_slice(&sums[first as usize..(first + job.blocks) as usize]);
    }
    Ok(Some(all))
}

/// Number of the first block whose sum is not the reference times the number of repetitions.
fn wrong_block(reference: &[u32], job: &Job, sums: &[u32]) -> Option<u32> {
    (0..BLOCKS).zip(reference.iter().zip(sums)).find_map(|(block, (reference, sum))| {
        let position = (block + BLOCKS - job.first) % BLOCKS;
        let repetitions = job.blocks / BLOCKS + u32::from(position < job.blocks % BLOCKS);
        (reference.wrapping_mul(repetitions) != *sum).then_some(block)
    })
}

/// Length of a dispatch. Windows resets the driver after two seconds, and the desktop has to
/// wait for the current dispatch before it can draw.
struct Pace {
    blocks: u32,
}

impl Pace {
    const TARGET: Duration = Duration::from_millis(15);
    /// Direct3D 11 allows no more groups in one direction.
    const MAX_BLOCKS: u32 = 65_535;

    fn new() -> Self {
        Self { blocks: 1 }
    }

    /// Grows slowly, since the clock of an idle card is still low, and shrinks at once.
    fn adapt(&mut self, time: Duration) {
        let factor = Self::TARGET.as_secs_f64() / time.as_secs_f64().max(1e-6);
        let blocks = f64::from(self.blocks) * factor.min(1.5);
        self.blocks = (blocks.ceil() as u32).clamp(1, Self::MAX_BLOCKS);
    }
}

struct Job {
    first: u32,
    blocks: u32,
    submitted: Instant,
    /// Index in [`Card::results`].
    slot: usize,
}

struct Card {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    load: ID3D11ComputeShader,
    fill: ID3D11ComputeShader,
    work: ID3D11Buffer,
    source: ID3D11ShaderResourceView,
    source_target: ID3D11UnorderedAccessView,
    sums: ID3D11Buffer,
    sums_target: ID3D11UnorderedAccessView,
    /// Copies of `sums` that the CPU can read, one per dispatch in the queue.
    results: Vec<ID3D11Buffer>,
    jobs: usize,
}

impl Card {
    fn open(adapter: &IDXGIAdapter1) -> Result<Self, Reason> {
        let (device, context) = create_device(adapter).map_err(|_| Reason::Unsupported)?;
        // The desktop and other programs go first. Works without administrator rights.
        if let Ok(device) = device.cast::<IDXGIDevice>() {
            let _ = unsafe { device.SetGPUThreadPriority(-7) };
        }
        let card = Self::create(&device, context).map_err(|error| reason(&device, &error))?;
        for slice in 0..SOURCE_LENGTH / FILL_SLICE {
            card.fill_slice(slice);
        }
        Ok(card)
    }

    fn create(device: &ID3D11Device, context: ID3D11DeviceContext) -> WinResult<Self> {
        let source = structured_buffer(device, SOURCE_LENGTH, 16)?;
        let sums = structured_buffer(device, BLOCKS, 4)?;
        let work = buffer(
            device,
            D3D11_BUFFER_DESC {
                ByteWidth: 16,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            },
        )?;
        let results = (0..IN_FLIGHT)
            .map(|_| {
                buffer(
                    device,
                    D3D11_BUFFER_DESC {
                        ByteWidth: BLOCKS * 4,
                        Usage: D3D11_USAGE_STAGING,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        ..Default::default()
                    },
                )
            })
            .collect::<WinResult<_>>()?;
        Ok(Self {
            load: compute_shader(device, c"load")?,
            fill: compute_shader(device, c"fill")?,
            source: created(|view| unsafe {
                device.CreateShaderResourceView(&source, None, Some(view))
            })?,
            source_target: target(device, &source)?,
            sums_target: target(device, &sums)?,
            device: device.clone(),
            context,
            work,
            sums,
            results,
            jobs: 0,
        })
    }

    /// Writes data that is already there again. That is the write traffic of the test, and a
    /// bit that has changed in the memory of the card is not reported forever.
    fn fill_slice(&self, slice: u32) {
        self.dispatch(
            &self.fill,
            slice * FILL_SLICE,
            &self.source_target,
            None,
            |context| unsafe {
                context.Dispatch(FILL_SLICE / FILL_THREADS, 1, 1);
            },
        );
    }

    fn submit(&mut self, first: u32, blocks: u32) -> Job {
        let slot = self.jobs % IN_FLIGHT;
        self.fill_slice(self.jobs as u32 % (SOURCE_LENGTH / FILL_SLICE));
        self.jobs += 1;
        self.update(&self.sums, &[0; BLOCKS as usize]);
        let source = Some(&self.source);
        self.dispatch(&self.load, first, &self.sums_target, source, |context| unsafe {
            context.Dispatch(GROUPS_PER_BLOCK, blocks, 1);
        });
        unsafe {
            self.context.CopyResource(&self.results[slot], &self.sums);
            self.context.Flush();
        }
        Job { first, blocks, submitted: Instant::now(), slot }
    }

    fn dispatch(
        &self,
        shader: &ID3D11ComputeShader,
        first: u32,
        target: &ID3D11UnorderedAccessView,
        source: Option<&ID3D11ShaderResourceView>,
        start: impl Fn(&ID3D11DeviceContext),
    ) {
        self.update(&self.work, &[first, 0, 0, 0]);
        unsafe {
            // The target first. A buffer that is still a target cannot become a source.
            let target = Some(target.clone());
            self.context.CSSetShaderResources(0, Some(&[None]));
            self.context.CSSetUnorderedAccessViews(0, 1, Some(&target), None);
            self.context.CSSetShaderResources(0, Some(&[source.cloned()]));
            self.context.CSSetConstantBuffers(0, Some(&[Some(self.work.clone())]));
            self.context.CSSetShader(shader, None);
        }
        start(&self.context);
    }

    fn update(&self, buffer: &ID3D11Buffer, data: &[u32]) {
        unsafe { self.context.UpdateSubresource(buffer, 0, None, data.as_ptr().cast(), 0, 0) };
    }

    /// `None` if the run was stopped. Asks again and again instead of blocking, so that a card
    /// that no longer answers does not delay the end.
    fn wait(&self, job: &Job, report: &Report) -> Result<Option<Vec<u32>>, Reason> {
        let result = &self.results[job.slot];
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        loop {
            let mapped = unsafe {
                self.context.Map(
                    result,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut data),
                )
            };
            match mapped {
                Ok(()) => break,
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => {}
                Err(error) => return Err(reason(&self.device, &error)),
            }
            if report.stopped() {
                return Ok(None);
            }
            sleep(Duration::from_millis(1));
        }
        unsafe {
            let sums = std::slice::from_raw_parts(data.pData.cast::<u32>(), BLOCKS as usize);
            let sums = sums.to_vec();
            self.context.Unmap(result, 0);
            Ok(Some(sums))
        }
    }
}

fn reason(device: &ID3D11Device, error: &Error) -> Reason {
    if unsafe { device.GetDeviceRemovedReason() }.is_err() {
        Reason::DeviceLost
    } else if error.code() == E_OUTOFMEMORY {
        Reason::NotEnoughMemory
    } else {
        Reason::Unsupported
    }
}

/// The hardware adapter with the most memory of its own, with its name.
fn strongest_adapter() -> Result<(IDXGIAdapter1, String), Reason> {
    let factory = create_factory().map_err(|_| Reason::Unsupported)?;
    (0..)
        .map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok())
        .filter_map(|adapter| {
            let description = unsafe { adapter.GetDesc1() }.ok()?;
            let software = description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
            (!software).then_some((adapter, description))
        })
        .max_by_key(|(_, description)| description.DedicatedVideoMemory)
        .map(|(adapter, description)| {
            let name = String::from_utf16_lossy(&description.Description);
            (adapter, name.trim_end_matches('\0').to_owned())
        })
        .ok_or(Reason::NoGraphicsCard)
}

type CreateFactoryFn =
    unsafe extern "system" fn(*const GUID, *mut Option<IDXGIFactory1>) -> HRESULT;
type CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void,
    D3D_DRIVER_TYPE,
    HMODULE,
    D3D11_CREATE_DEVICE_FLAG,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut Option<ID3D11Device>,
    *mut D3D_FEATURE_LEVEL,
    *mut Option<ID3D11DeviceContext>,
) -> HRESULT;
type CompileFn = unsafe extern "system" fn(
    *const c_void,
    usize,
    PCSTR,
    *const c_void,
    *mut c_void,
    PCSTR,
    PCSTR,
    u32,
    u32,
    *mut Option<ID3DBlob>,
    *mut Option<ID3DBlob>,
) -> HRESULT;

/// Ordinary imports would first look for these DLLs next to the program. The library stays
/// loaded until the process ends.
fn system_function(library: &str, name: &CStr) -> WinResult<unsafe extern "system" fn() -> isize> {
    unsafe {
        let module = LoadLibraryExW(&HSTRING::from(library), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        GetProcAddress(module, PCSTR(name.as_ptr().cast())).ok_or_else(Error::from_thread)
    }
}

fn create_factory() -> WinResult<IDXGIFactory1> {
    let function = system_function("dxgi.dll", c"CreateDXGIFactory1")?;
    unsafe {
        let create =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFactoryFn>(function);
        created(|factory| create(&IDXGIFactory1::IID, factory).ok())
    }
}

fn create_device(adapter: &IDXGIAdapter1) -> WinResult<(ID3D11Device, ID3D11DeviceContext)> {
    let function = system_function("d3d11.dll", c"D3D11CreateDevice")?;
    let mut context = None;
    let device = unsafe {
        let create =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateDeviceFn>(function);
        created(|device| {
            create(
                adapter.as_raw(),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_SINGLETHREADED,
                [D3D_FEATURE_LEVEL_11_0].as_ptr(),
                1,
                D3D11_SDK_VERSION,
                device,
                std::ptr::null_mut(),
                &mut context,
            )
            .ok()
        })?
    };
    Ok((device, context.ok_or_else(Error::empty)?))
}

fn compile(entry: &CStr) -> WinResult<ID3DBlob> {
    let function = system_function("d3dcompiler_47.dll", c"D3DCompile")?;
    let source = format!(
        "#define BLOCKS {BLOCKS}\n#define GROUPS_PER_BLOCK {GROUPS_PER_BLOCK}\n\
         #define SOURCE_LENGTH {SOURCE_LENGTH}\n#define FILL_THREADS {FILL_THREADS}\n#line 1\n{}",
        include_str!("gpu.hlsl")
    );
    unsafe {
        let compile =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CompileFn>(function);
        created(|code| {
            compile(
                source.as_ptr().cast(),
                source.len(),
                PCSTR::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                PCSTR(entry.as_ptr().cast()),
                PCSTR(c"cs_5_0".as_ptr().cast()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                code,
                std::ptr::null_mut(),
            )
            .ok()
        })
    }
}

fn compute_shader(device: &ID3D11Device, entry: &CStr) -> WinResult<ID3D11ComputeShader> {
    let code = compile(entry)?;
    created(|shader| unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize());
        device.CreateComputeShader(bytes, None, Some(shader))
    })
}

fn structured_buffer(device: &ID3D11Device, length: u32, element: u32) -> WinResult<ID3D11Buffer> {
    buffer(
        device,
        D3D11_BUFFER_DESC {
            ByteWidth: length * element,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0) as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: element,
            ..Default::default()
        },
    )
}

fn buffer(device: &ID3D11Device, description: D3D11_BUFFER_DESC) -> WinResult<ID3D11Buffer> {
    created(|buffer| unsafe { device.CreateBuffer(&description, None, Some(buffer)) })
}

fn target(device: &ID3D11Device, buffer: &ID3D11Buffer) -> WinResult<ID3D11UnorderedAccessView> {
    created(|view| unsafe { device.CreateUnorderedAccessView(buffer, None, Some(view)) })
}

/// Direct3D returns new objects through a pointer.
fn created<T>(create: impl FnOnce(*mut Option<T>) -> WinResult<()>) -> WinResult<T> {
    let mut object = None;
    create(&mut object)?;
    object.ok_or_else(Error::empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Part};

    fn reference_sums() -> Vec<u32> {
        (0..BLOCKS).map(|block| crate::mix(block.into()) as u32).collect()
    }

    /// Adds up the blocks one after the other, like the card does.
    fn dispatch(first: u32, blocks: u32) -> (Job, Vec<u32>) {
        let reference = reference_sums();
        let mut sums = vec![0u32; BLOCKS as usize];
        for block in (first..first + blocks).map(|block| (block % BLOCKS) as usize) {
            sums[block] = sums[block].wrapping_add(reference[block]);
        }
        (Job { first, blocks, submitted: Instant::now(), slot: 0 }, sums)
    }

    #[test]
    fn accepts_every_section_of_the_blocks() {
        for (first, blocks) in [(0, 1), (1000, 100), (5, BLOCKS), (1023, 3 * BLOCKS + 17)] {
            let (job, sums) = dispatch(first, blocks);
            assert_eq!(wrong_block(&reference_sums(), &job, &sums), None, "{first} {blocks}");
        }
    }

    #[test]
    fn finds_one_wrong_bit() {
        for (first, blocks, wrong) in [(0, 10, 3), (1000, 100, 20), (0, 2 * BLOCKS, 1023)] {
            let (job, mut sums) = dispatch(first, blocks);
            sums[wrong as usize] ^= 1 << 31;
            assert_eq!(wrong_block(&reference_sums(), &job, &sums), Some(wrong));
        }
        // A block that should not have been calculated at all.
        let (job, mut sums) = dispatch(0, 10);
        sums[500] = 1;
        assert_eq!(wrong_block(&reference_sums(), &job, &sums), Some(500));
    }

    #[test]
    fn dispatches_grow_slowly_and_shrink_at_once() {
        let mut pace = Pace::new();
        // Time per block on a fast card. Waiting takes at least a millisecond.
        let time = |blocks: u32| Duration::from_micros(1000).max(Duration::from_micros(3) * blocks);
        let mut previous = pace.blocks;
        for _ in 0..40 {
            pace.adapt(time(pace.blocks));
            assert!(pace.blocks <= previous * 3 / 2 + 1);
            assert!(time(pace.blocks) < Duration::from_millis(24));
            previous = pace.blocks;
        }
        assert_eq!(pace.blocks, 5000);
        pace.adapt(Duration::from_millis(150));
        assert_eq!(pace.blocks, 500);
        pace.adapt(Duration::from_secs(2));
        pace.adapt(Duration::from_secs(2));
        assert_eq!(pace.blocks, 1);
        (0..100).for_each(|_| pace.adapt(Duration::ZERO));
        assert_eq!(pace.blocks, Pace::MAX_BLOCKS);
    }

    #[test]
    fn the_shaders_compile() {
        for entry in [c"load", c"fill"] {
            assert!(compile(entry).is_ok(), "{entry:?}");
        }
    }

    /// The reference comes from blocks one by one, the run repeats them in long dispatches.
    #[test]
    #[ignore = "needs a graphics card"]
    fn runs_on_the_real_card() {
        let (report, output) = Report::for_test(Part::Gpu, Duration::from_secs(3));
        assert_eq!(run(&report), Ok(()));
        let (dispatches, errors) = report.counts();
        println!("{:?}, {dispatches} dispatches", output.events());
        assert!(matches!(output.events()[..], [Event::Started(Start::Gpu { .. })]));
        assert!(dispatches > 20);
        assert_eq!(errors, 0);
    }
}
