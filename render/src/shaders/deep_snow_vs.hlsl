// 3D volumetric ground snow vertex shader.
// Uses calibrated depth projection (z = a * w + b) matching CS2's reversed-Z DSV.

cbuffer DeepSnowCB : register(b0)
{
    float4 ds_row0;       // world_to_clip row 0
    float4 ds_row1;       // world_to_clip row 1
    float4 ds_depth;      // x = depth_a, y = depth_b (z = a * w + b), z = unused, w = unused
    float4 ds_row3;       // world_to_clip row 3
    float4 ds_eye;        // xyz = camera world pos, w = hdr_gain
    float4 ds_color;      // rgb = snow tint (linear-ish), a = sparkle_strength
    float4 ds_params;     // x = time_sec, y = max_distance, z = night_factor, w = unused
};

struct VsIn
{
    float3 pos : POSITION;
    float4 nrm : NORMAL;     // snorm8 -> [-1, 1]
    float4 dat : TEXCOORD0;  // unorm8 -> x=ao, y=thickness/32, z=lip, w=seed
};

struct VsOut
{
    float4 pos : SV_POSITION;
    float3 wp  : TEXCOORD0;
    float3 n   : TEXCOORD1;
    float4 dat : TEXCOORD2;
};

VsOut main(VsIn i)
{
    VsOut o;
    float4 p = float4(i.pos, 1.0);
    float w = dot(ds_row3, p);
    o.pos = float4(
        dot(ds_row0, p),
        dot(ds_row1, p),
        ds_depth.x * w + ds_depth.y,
        w
    );
    o.wp = i.pos;
    o.n = i.nrm.xyz;
    o.dat = float4(i.dat.x, i.dat.y * 32.0, i.dat.z, i.dat.w);
    return o;
}
