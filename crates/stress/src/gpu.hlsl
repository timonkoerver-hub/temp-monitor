// Compute shaders of the graphics card part. BLOCKS, GROUPS_PER_BLOCK, SOURCE_LENGTH and
// FILL_THREADS are defined by gpu.rs.
//
// Every thread calculates from its own number and from read-only data, and the sums are integer
// additions, whose order does not matter. The result of a block is therefore always the same.

#define THREADS 64
#define READS 8
#define PAIRS_PER_READ 128

cbuffer Work : register(b0)
{
    // First block for `load`, first element for `fill`.
    uint First;
    uint3 Unused;
};

StructuredBuffer<float4> Source : register(t0);
RWStructuredBuffer<uint> Sums : register(u0);
RWStructuredBuffer<float4> Target : register(u0);

groupshared uint GroupSum;

// Four different values from 0.5 to 1 with all mantissa bits in use.
float4 values(uint number)
{
    uint4 bits = (number + uint4(0x0B4B82E3, 0x5F356495, 0xA1C3F06D, 0xE96D7A1F)) * 0x9E3779B1;
    bits = (bits ^ (bits >> 15)) * 0x85EBCA6B;
    bits ^= bits >> 13;
    return asfloat(0x3F000000 | (bits >> 9));
}

[numthreads(FILL_THREADS, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID)
{
    Target[First + id.x] = values(First + id.x);
}

// One row of the dispatch is one block.
[numthreads(THREADS, 1, 1)]
void load(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    if (lane == 0)
    {
        GroupSum = 0;
    }
    GroupMemoryBarrierWithGroupSync();

    uint block = (First + group.y) % BLOCKS;
    uint number = (block * GROUPS_PER_BLOCK + group.x) * THREADS + lane;
    float4 x = values(~number);
    float4 y = values(number ^ 0x55555555);
    [loop]
    for (uint i = 0; i < READS; ++i)
    {
        float4 factor = Source[(number + i * (SOURCE_LENGTH / READS)) % SOURCE_LENGTH];
        // Moves each pair on a closed curve. The values neither grow nor shrink, so an error
        // is not damped away until the end. Rounding can hide one in the lowest bits.
        [loop]
        for (uint j = 0; j < PAIRS_PER_READ / 16; ++j)
        {
            [unroll]
            for (uint k = 0; k < 16; ++k)
            {
                x = mad(y, factor, x);
                y = mad(x, -factor, y);
            }
        }
    }
    // Odd factors keep every bit of every value in the sum.
    uint sum = dot(asuint(x), uint4(0x9E3779B1, 0x85EBCA77, 0xC2B2AE3D, 0x27D4EB2F))
        + dot(asuint(y), uint4(0x165667B1, 0xD3A2646D, 0xFD7046C5, 0xB55A4F09));
    InterlockedAdd(GroupSum, sum);
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0)
    {
        InterlockedAdd(Sums[block], GroupSum);
    }
}
