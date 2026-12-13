// 3D volumetric ground snow pixel shader.
// Samples the resolved scene color under each snow pixel (t0) to inherit real
// map sunlight, building shadows, and local lights, with a clean fallback when
// no scene copy is bound.

Texture2D scene_tex : register(t0);
SamplerState smp_linear : register(s0);

cbuffer DeepSnowCB : register(b0)
{
    float4 ds_row0;
    float4 ds_row1;
    float4 ds_depth;      // x = depth_a, y = depth_b, z = inv_width, w = inv_height
    float4 ds_row3;
    float4 ds_eye;        // xyz = camera world pos, w = hdr_gain
    float4 ds_color;      // rgb = snow tint (linear), a = sparkle_strength
    float4 ds_params;     // x = time_sec, y = max_distance, z = night_factor, w = has_scene_srv
};

struct VsOut
{
    float4 pos : SV_POSITION;
    float3 wp  : TEXCOORD0;
    float3 n   : TEXCOORD1;
    float4 dat : TEXCOORD2; // x=ao, y=thickness(u), z=lip, w=seed
};

float luma(float3 c)
{
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float hash12(float2 p)
{
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float value_noise(float2 p)
{
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    float a = hash12(i);
    float b = hash12(i + float2(1.0, 0.0));
    float c = hash12(i + float2(0.0, 1.0));
    float d = hash12(i + float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float fbm3(float2 p)
{
    float v = 0.0;
    float amp = 0.5;
    [unroll]
    for (int k = 0; k < 3; ++k)
    {
        v += amp * value_noise(p);
        p = p * 2.07 + float2(17.3, 9.2);
        amp *= 0.5;
    }
    return v;
}

// Local neighborhood max luminance removes dark brick/asphalt albedo detail
// while preserving real building shadows and sunlit patches from the map.
float sample_local_light(float2 uv, float2 texel)
{
    float l0 = luma(scene_tex.SampleLevel(smp_linear, uv, 0).rgb);
    float m = l0;
    [unroll]
    for (int k = 0; k < 8; ++k)
    {
        float ang = k * 0.785398 + 0.39;
        float r = (k & 1) ? 7.0 : 3.0;
        float2 q = saturate(uv + float2(cos(ang), sin(ang)) * r * texel);
        m = max(m, luma(scene_tex.SampleLevel(smp_linear, q, 0).rgb));
    }
    return lerp(l0, m, 0.75);
}

float4 main(VsOut i) : SV_Target
{
    float3 rel = i.wp - ds_eye.xyz;
    float dist = length(rel);
    float horiz_dist = length(rel.xy);
    float thick = i.dat.y;

    float alpha = saturate(thick * 1.35);
    float max_dist = max(ds_params.y, 512.0);
    alpha *= 1.0 - smoothstep(max_dist - 550.0, max_dist, horiz_dist);
    if (alpha <= 0.01)
    {
        discard;
    }

    // Soft wind-sculpted micro-relief on the snow surface.
    float3 n = normalize(i.n);
    float near_detail = 1.0 - smoothstep(350.0, 1600.0, dist);
    float2 g = float2(
        value_noise(i.wp.xy / 6.0 + i.wp.z * 0.06) - 0.5,
        value_noise(i.wp.yx / 6.0 + 13.7) - 0.5
    );
    n = normalize(n + float3(g * 0.28 * near_detail, 0.0));

    float up = saturate(n.z);
    float shade = lerp(0.84, 1.0, saturate(n.z * 0.6 + 0.4));
    shade *= lerp(0.90, 1.0, i.dat.x);
    shade *= 1.0 + (fbm3(i.wp.xy / 15.0) - 0.5) * 0.09 * near_detail;

    float hdr_gain = ds_eye.w;
    float night = saturate(ds_params.z);
    float light_level = hdr_gain;
    float rel_light = 0.65;

    [branch]
    if (ds_params.w > 0.5)
    {
        float2 texel = ds_depth.zw;
        float2 uv = saturate(i.pos.xy * texel);
        float local_l = sample_local_light(uv, texel);
        // Map underlying scene luminance to realistic snow radiance:
        // keep a bright sky-lit floor in shadows so snow never turns muddy grey,
        // and boost cleanly in direct sunlight.
        float floor_l = hdr_gain * 0.55;
        float ceil_l = hdr_gain * 2.15;
        float mapped = clamp(local_l * 3.1, floor_l, ceil_l);
        light_level = mapped;
        rel_light = saturate((mapped - floor_l) / max(ceil_l - floor_l, 1e-3));
    }
    else
    {
        float3 sun_dir = normalize(float3(0.45, 0.32, 0.84));
        float ndl = saturate(dot(n, sun_dir));
        rel_light = saturate(ndl * 0.75 + up * 0.25);
        light_level = hdr_gain * lerp(0.75, 1.15, rel_light);
    }

    // Cool sky-blue shadow tint so volume and building shadows read naturally.
    float3 shadow_tint = lerp(float3(0.82, 0.91, 1.08), float3(1.0, 1.0, 1.0), saturate(rel_light + up * 0.2));
    float3 night_tint = lerp(float3(1.0, 1.0, 1.0), float3(0.68, 0.80, 1.05), night);
    float night_scale = lerp(1.0, 0.45, night);

    float3 vdir = normalize(-rel);
    float fresnel = pow(1.0 - saturate(dot(n, vdir)), 3.0) * 0.08 * up * light_level;

    float3 col = (ds_color.rgb * light_level * shade * shadow_tint + fresnel) * night_tint * night_scale;

    // Crisp crystalline snow glints near the viewer, stronger in sunlit areas.
    float3 cell = floor(i.wp / 1.7);
    float h = hash12(cell.xy + cell.z * 37.17);
    float tw = frac(h * 57.3 + dot(vdir, float3(13.1, 7.7, 5.3)) * 2.1 + ds_params.x * 0.16);
    float spark = step(0.985, h)
        * smoothstep(0.68, 1.0, tw)
        * (1.0 - smoothstep(220.0, 880.0, dist))
        * saturate(ds_color.a)
        * up;
    col += spark * light_level * night_scale * 1.45 * saturate(rel_light + 0.25);

    return float4(col, alpha);
}
