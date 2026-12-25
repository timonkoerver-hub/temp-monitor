//! Writes one test file and then only reads it.
//!
//! Reading loads a drive as much as writing but does not wear it out. The file bypasses the
//! cache of Windows, so every read reaches the drive. Windows deletes the file as soon as its
//! handle is closed, even when this process crashes.

use std::ffi::c_void;
use std::fs;
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    ERROR_CRC, ERROR_DISK_FULL, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE,
    HANDLE, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, DELETE, FILE_ALLOCATION_INFO, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, FileAllocationInfo, GetDiskFreeSpaceExW, GetDriveTypeW,
    ReadFile, SetFileInformationByHandle, WriteFile,
};
use windows::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Error, HSTRING, Result as WinResult};

use crate::event::{Fault, Reason, Start};
use crate::mix;
use crate::run::Report;

const FOLDER: &str = "TempMonitor-Stresstest";
/// A nearly full drive slows down and wears out faster. Windows also needs room.
const MIN_FREE: u64 = 20 << 30;
const LARGE: usize = 1 << 20;
const SMALL: usize = 4096;
const LARGE_REQUESTS: usize = 8;
const SMALL_REQUESTS: usize = 32;

/// `size` is rounded down to whole blocks of 1 MiB.
pub(crate) fn run(report: &Report, letter: char, size: u64) -> Result<(), Reason> {
    let root = PathBuf::from(format!(r"{letter}:\"));
    if !is_fixed_drive(&root) {
        return Err(Reason::Io);
    }
    if free_bytes(&root).ok_or(Reason::Io)? < MIN_FREE {
        return Err(Reason::NotEnoughSpace);
    }
    let file = TestFile::create(&root, &std::env::temp_dir(), size)?;
    report.started(Start::Ssd { bytes: file.size });
    if file.write(report)? { file.read(report) } else { Ok(()) }
}

fn is_fixed_drive(root: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    unsafe { GetDriveTypeW(&HSTRING::from(root)) == DRIVE_FIXED }
}

fn free_bytes(root: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(root), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Removes the folder when dropped, but only if nothing is in it.
struct Folder(PathBuf);

impl Folder {
    /// In the root of the drive, or in the temporary folder if only administrators may write to
    /// the root and the temporary folder is on the same drive.
    fn create(root: &Path, temporary: &Path) -> Result<Self, Reason> {
        match Self::create_in(root) {
            Err(ErrorKind::PermissionDenied) if temporary.starts_with(root) => {
                Self::create_in(temporary).map_err(|_| Reason::Io)
            }
            result => result.map_err(|_| Reason::Io),
        }
    }

    fn create_in(parent: &Path) -> Result<Self, ErrorKind> {
        let path = parent.join(FOLDER);
        match fs::create_dir(&path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.kind()),
            _ => {}
        }
        // Everybody can create folders in the root. A link prepared there must not lead this
        // possibly elevated process to another place.
        let data = fs::symlink_metadata(&path).map_err(|error| error.kind())?;
        let link = data.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
        if !data.is_dir() || link {
            return Err(ErrorKind::NotADirectory);
        }
        let folder = Self(path);
        folder.remove_leftovers();
        Ok(folder)
    }

    /// After a crash of Windows the file of that run is still there. Files of a test that is
    /// running cannot be deleted, because it shares them with nobody.
    fn remove_leftovers(&self) {
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if entry.file_name().to_str().is_some_and(is_test_file) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn file_name(seed: u64) -> String {
    format!("test-{seed:016x}.tmp")
}

fn is_test_file(name: &str) -> bool {
    let seed = name.strip_prefix("test-").and_then(|name| name.strip_suffix(".tmp"));
    seed.and_then(|seed| u64::from_str_radix(seed, 16).ok())
        .is_some_and(|seed| file_name(seed) == name)
}

impl Drop for Folder {
    fn drop(&mut self) {
        // Fails if the folder is not empty.
        let _ = fs::remove_dir(&self.0);
    }
}

struct TestFile {
    // Before the folder, which is only empty when the file is closed.
    handle: OwnedHandle,
    _folder: Folder,
    size: u64,
    /// Different for every run, so that old data on the drive never looks right.
    seed: u64,
}

impl TestFile {
    fn create(root: &Path, temporary: &Path, size: u64) -> Result<Self, Reason> {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos());
        let seed = mix(time as u64 ^ u64::from(std::process::id()) << 40);
        let folder = Folder::create(root, temporary)?;
        let path = folder.0.join(file_name(seed));
        let handle = unsafe {
            CreateFileW(
                &HSTRING::from(path.as_path()),
                GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0,
                FILE_SHARE_NONE,
                None,
                // Never opens a file that is already there.
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL
                    | FILE_FLAG_DELETE_ON_CLOSE
                    | FILE_FLAG_NO_BUFFERING
                    | FILE_FLAG_OVERLAPPED,
                None,
            )
            .map(|handle| OwnedHandle::from_raw_handle(handle.0))
        };
        let handle = handle.map_err(|error| reason(&error))?;
        let file = Self { handle, _folder: folder, size: size / LARGE as u64 * LARGE as u64, seed };
        file.reserve_space().map_err(|error| reason(&error))?;
        Ok(file)
    }

    /// Fails at the start and not in the middle if the space is not there.
    fn reserve_space(&self) -> WinResult<()> {
        let info = FILE_ALLOCATION_INFO { AllocationSize: self.size as i64 };
        unsafe {
            SetFileInformationByHandle(
                self.raw(),
                FileAllocationInfo,
                (&raw const info).cast::<c_void>(),
                size_of_val(&info) as u32,
            )
        }
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }

    /// Every byte once, from the start to the end. NTFS would fill a gap with zeros and write
    /// twice. Returns false if the run was stopped before the file was complete.
    fn write(&self, report: &Report) -> Result<bool, Reason> {
        report.written(0);
        let mut request = Request::new(self, LARGE).map_err(|error| reason(&error))?;
        for offset in (0..self.size).step_by(LARGE) {
            if report.stopped() {
                return Ok(false);
            }
            fill(request.buffer.words_mut(), self.seed, offset);
            request.start(offset, Access::Write).map_err(|error| reason(&error))?;
            match request.finish(report) {
                Finished::Complete => {}
                Finished::Stopped => return Ok(false),
                Finished::Failed(error) => return Err(reason(&error)),
            }
            report.written(((offset + LARGE as u64) * 100 / self.size) as u8);
        }
        Ok(true)
    }

    /// Two threads, so that the small requests do not wait for the large ones.
    fn read(&self, report: &Report) -> Result<(), Reason> {
        let places = |length: usize| self.size / length as u64;
        thread::scope(|scope| {
            let large = scope.spawn(|| {
                self.read_all(report, LARGE, LARGE_REQUESTS, |count| count % places(LARGE))
            });
            let small = self.read_all(report, SMALL, SMALL_REQUESTS, |count| {
                mix(count ^ self.seed) % places(SMALL)
            });
            large.join().expect("does not panic").and(small)
        })
    }

    /// Keeps `depth` requests of `length` bytes open. `place` gives the position of the next
    /// request in units of its length.
    fn read_all(
        &self,
        report: &Report,
        length: usize,
        depth: usize,
        place: impl Fn(u64) -> u64,
    ) -> Result<(), Reason> {
        let mut requests = (0..depth)
            .map(|_| Request::new(self, length))
            .collect::<WinResult<Vec<_>>>()
            .map_err(|error| reason(&error))?;
        let mut offsets = (0..).map(|count| place(count) * length as u64);
        let mut start = |request: &mut Request| {
            let offset = offsets.next().unwrap_or(0);
            request.start(offset, Access::Read).map_err(|error| reason(&error))
        };
        requests.iter_mut().try_for_each(&mut start)?;
        loop {
            for request in &mut requests {
                match request.finish(report) {
                    Finished::Complete => {
                        if let Some(offset) = request.wrong_byte() {
                            report.error(Fault::Ssd { place: format!("offset {offset}") });
                        }
                        report.add(length as u64);
                    }
                    Finished::Stopped => return Ok(()),
                    // The drive itself knows that this place is damaged. Others are still fine.
                    Finished::Failed(error) if error.code() == ERROR_CRC.to_hresult() => {
                        let place = format!("offset {} unreadable", request.offset);
                        report.error(Fault::Ssd { place });
                    }
                    Finished::Failed(error) => return Err(reason(&error)),
                }
                start(request)?;
            }
        }
    }
}

fn reason(error: &Error) -> Reason {
    if error.code() == ERROR_DISK_FULL.to_hresult() { Reason::NotEnoughSpace } else { Reason::Io }
}

fn expected(seed: u64, position: u64) -> u64 {
    mix(seed.wrapping_add(position))
}

/// `offset` is the position of the buffer in the file in bytes.
fn fill(words: &mut [u64], seed: u64, offset: u64) {
    for (position, word) in (offset / 8..).zip(words) {
        *word = expected(seed, position);
    }
}

/// Offset in the file of the first word that differs.
fn wrong_word(words: &[u64], seed: u64, offset: u64) -> Option<u64> {
    (offset / 8..)
        .zip(words)
        .find_map(|(position, word)| (*word != expected(seed, position)).then_some(position * 8))
}

enum Access {
    Read,
    Write,
}

enum Finished {
    Complete,
    Stopped,
    Failed(Error),
}

/// One transfer that runs while the thread does something else. The drive writes to `buffer`
/// and Windows to `state` until then, so neither may move or be freed.
struct Request<'a> {
    file: &'a TestFile,
    buffer: Pages,
    state: Box<OVERLAPPED>,
    event: OwnedHandle,
    offset: u64,
    pending: bool,
}

impl<'a> Request<'a> {
    fn new(file: &'a TestFile, length: usize) -> WinResult<Self> {
        let event = unsafe {
            let event = CreateEventW(None, true, false, None)?;
            OwnedHandle::from_raw_handle(event.0)
        };
        let buffer = Pages::new(length)?;
        Ok(Self { file, buffer, state: Box::default(), event, offset: 0, pending: false })
    }

    fn start(&mut self, offset: u64, access: Access) -> WinResult<()> {
        self.offset = offset;
        *self.state =
            OVERLAPPED { hEvent: HANDLE(self.event.as_raw_handle()), ..Default::default() };
        self.state.Anonymous.Anonymous.Offset = offset as u32;
        self.state.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let state = Some(&raw mut *self.state);
        let result = unsafe {
            match access {
                Access::Read => {
                    ReadFile(self.file.raw(), Some(self.buffer.bytes_mut()), None, state)
                }
                Access::Write => {
                    WriteFile(self.file.raw(), Some(self.buffer.bytes_mut()), None, state)
                }
            }
        };
        match result {
            Err(error) if error.code() != ERROR_IO_PENDING.to_hresult() => Err(error),
            _ => {
                self.pending = true;
                Ok(())
            }
        }
    }

    /// Waits for the end of the transfer or of the run.
    fn finish(&mut self, report: &Report) -> Finished {
        const PATIENCE_MS: u32 = 50;
        let mut done = 0;
        loop {
            if report.stopped() {
                return Finished::Stopped;
            }
            let result = unsafe {
                GetOverlappedResultEx(self.file.raw(), &*self.state, &mut done, PATIENCE_MS, false)
            };
            match result {
                Err(error) if is_waiting(&error) => {}
                result => {
                    self.pending = false;
                    return match result {
                        Ok(()) if done as usize == self.buffer.length => Finished::Complete,
                        Ok(()) => Finished::Failed(Error::empty()),
                        Err(error) => Finished::Failed(error),
                    };
                }
            }
        }
    }

    fn wrong_byte(&self) -> Option<u64> {
        wrong_word(self.buffer.words(), self.file.seed, self.offset)
    }
}

fn is_waiting(error: &Error) -> bool {
    [WIN32_ERROR(WAIT_TIMEOUT.0), ERROR_IO_INCOMPLETE]
        .into_iter()
        .any(|code| error.code() == code.to_hresult())
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if self.pending {
            // The buffer must stay until the drive has let go of it.
            unsafe {
                let state = &raw const *self.state;
                let _ = CancelIoEx(self.file.raw(), Some(state));
                let _ = GetOverlappedResult(self.file.raw(), state, &mut 0, true);
            }
        }
    }
}

/// Memory aligned to a page, which unbuffered access needs.
struct Pages {
    start: *mut u8,
    length: usize,
}

impl Pages {
    fn new(length: usize) -> WinResult<Self> {
        let start = unsafe { VirtualAlloc(None, length, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        if start.is_null() {
            return Err(Error::from_thread());
        }
        Ok(Self { start: start.cast(), length })
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.start, self.length) }
    }

    fn words(&self) -> &[u64] {
        unsafe { std::slice::from_raw_parts(self.start.cast(), self.length / 8) }
    }

    fn words_mut(&mut self) -> &mut [u64] {
        unsafe { std::slice::from_raw_parts_mut(self.start.cast(), self.length / 8) }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.start.cast(), 0, MEM_RELEASE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Part};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const SIZE: u64 = 16 << 20;

    /// A folder of its own for every test, below the temporary folder.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("stress-{name}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn file(&self) -> TestFile {
            TestFile::create(&self.0, &self.0, SIZE).unwrap()
        }

        fn content(&self) -> Vec<PathBuf> {
            let entries = fs::read_dir(self.0.join(FOLDER)).into_iter().flatten();
            entries.map(|entry| entry.unwrap().path()).collect()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn report(milliseconds: u64) -> (Report, crate::run::tests::Output) {
        Report::for_test(Part::Ssd, Duration::from_millis(milliseconds))
    }

    #[test]
    fn writes_and_reads_a_file_without_errors() {
        let place = Place::new("whole");
        let (report, output) = report(1500);
        let file = place.file();
        assert_eq!(place.content().len(), 1);
        assert_eq!(file.write(&report), Ok(true));
        assert_eq!(file.read(&report), Ok(()));
        assert!(report.counts().0 > SIZE, "{:?}", report.counts());
        assert_eq!(output.events(), []);
        drop(file);
        assert!(!place.0.join(FOLDER).exists());
    }

    /// One bit on the drive is wrong. Both kinds of requests have to find it.
    #[test]
    fn finds_a_wrong_bit_in_the_file() {
        let place = Place::new("wrong");
        let (report, output) = report(1500);
        let file = place.file();
        assert_eq!(file.write(&report), Ok(true));
        let wrong = 5 * LARGE as u64 + 8 * 1000;
        let mut request = Request::new(&file, LARGE).unwrap();
        fill(request.buffer.words_mut(), file.seed, 5 * LARGE as u64);
        request.buffer.words_mut()[1000] ^= 1 << 40;
        request.start(5 * LARGE as u64, Access::Write).unwrap();
        assert!(matches!(request.finish(&report), Finished::Complete));
        assert_eq!(file.read(&report), Ok(()));
        let events = output.events();
        assert!(!events.is_empty());
        let expected = Event::Error(Fault::Ssd { place: format!("offset {wrong}") });
        assert!(events.iter().all(|event| *event == expected), "{events:?}");
    }

    #[test]
    fn content_depends_on_place_and_run() {
        let mut words = vec![0; 512];
        fill(&mut words, 7, 4096);
        assert_eq!(wrong_word(&words, 7, 4096), None);
        assert_eq!(wrong_word(&words, 7, 8192), Some(8192));
        assert_eq!(wrong_word(&words, 8, 4096), Some(4096));
        words[511] ^= 1;
        assert_eq!(wrong_word(&words, 7, 4096), Some(4096 + 511 * 8));
    }

    #[test]
    fn leaves_foreign_files_alone() {
        let place = Place::new("foreign");
        let folder = place.0.join(FOLDER);
        fs::create_dir(&folder).unwrap();
        let foreign = folder.join("mine.txt");
        fs::write(&foreign, "keep").unwrap();
        drop(place.file());
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "keep");
        assert_eq!(place.content(), [foreign]);
    }

    /// What a crash of Windows leaves behind.
    #[test]
    fn removes_the_file_of_a_crashed_run() {
        let place = Place::new("leftover");
        let folder = place.0.join(FOLDER);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(file_name(7)), "old").unwrap();
        for name in ["test-7.tmp", "test-0000000000000007.txt", "test-000000000000000G.tmp"] {
            assert!(!is_test_file(name), "{name}");
        }
        let file = place.file();
        assert_eq!(place.content().len(), 1);
        // A second run must not touch the file of the first one.
        let second = place.file();
        assert_eq!(place.content().len(), 2);
        drop((file, second));
        assert_eq!(place.content(), [] as [PathBuf; 0]);
    }

    #[test]
    fn does_not_follow_a_link() {
        let place = Place::new("link");
        let elsewhere = place.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        // A junction, unlike a symbolic link, needs no special rights.
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/j"])
            .args([place.0.join(FOLDER), elsewhere])
            .stdout(Stdio::null())
            .status();
        assert!(made.unwrap().success());
        assert!(matches!(TestFile::create(&place.0, &place.0, SIZE), Err(Reason::Io)));
        fs::remove_dir(place.0.join(FOLDER)).unwrap();
    }

    #[test]
    fn stops_with_open_requests() {
        let place = Place::new("stop");
        let file = place.file();
        let (report, _) = report(60_000);
        assert_eq!(file.write(&report), Ok(true));
        thread::scope(|scope| {
            let reader = scope.spawn(|| file.read(&report));
            while report.counts().0 == 0 {
                thread::sleep(Duration::from_millis(5));
            }
            let start = Instant::now();
            report.stop();
            assert_eq!(reader.join().unwrap(), Ok(()));
            assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
        });
    }

    #[test]
    fn unsuitable_drives_are_refused() {
        let (report, _) = report(0);
        let used = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        let free = ('A'..='Z').enumerate().find(|(bit, _)| used & 1 << bit == 0);
        if let Some((_, letter)) = free {
            assert_eq!(run(&report, letter, SIZE), Err(Reason::Io));
        }
        assert!(free_bytes(&std::env::temp_dir()).is_some_and(|free| free > 0));
    }

    const CHILD: &str = "TEMP_MONITOR_STRESS_TEST_CHILD";

    /// Not a test of its own: the process that the next test kills.
    #[test]
    #[ignore = "started by a_killed_process_leaves_no_file"]
    fn child_with_an_open_file() {
        let Some(path) = std::env::var_os(CHILD) else { return };
        let file = TestFile::create(Path::new(&path), Path::new(&path), SIZE).unwrap();
        let (report, _) = report(30_000);
        assert_eq!(file.write(&report), Ok(true));
        let _ = file.read(&report);
    }

    #[test]
    fn a_killed_process_leaves_no_file() {
        let place = Place::new("killed");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ssd::tests::child_with_an_open_file", "--ignored"])
            .env(CHILD, &place.0)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while place.content().is_empty() && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        let before = place.content().len();
        thread::sleep(Duration::from_millis(200));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(before, 1);
        assert_eq!(place.content(), [] as [PathBuf; 0]);
    }
}
