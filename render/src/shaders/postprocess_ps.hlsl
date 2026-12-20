cbuffer PostProcessParams : register(b0) {
    float4 p0; // x=exposure, y=contrast, z=saturation, w=vibrance
    float4 p1; // x=temperature, y=tint, z=gamma, w=nightmode
    float4 p2; // x=vignette, y=sharpen, z=inv_w, w=inv_h
    float4 p3; // rgb=tint_color, a=tint_intensity
    float4 p4; // xy=camera_blur_uv, z=radial_blur, w=motion_blur_enabled
    float4 p5; // x=highlights, y=shadows, z=clarity, w=hdr_toning
    float4 p6; // x=bloom, y=grade_enabled, z=0, w=0
};

Texture2D gScene : register(t0);
SamplerState gSampler : register(s0);

struct PS_IN {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

float luma709(float3 c) {
    return dot(c, float3(0.2126f, 0.7152f, 0.0722f));
}

float hud_protection_mask(float2 uv) {
    // Softly exclude CS2 HUD regions so radar, health, ammo, timer, killfeed and crosshair stay sharp.
    float radar   = (1.0f - smoothstep(0.18f, 0.24f, uv.x)) * (1.0f - smoothstep(0.26f, 0.33f, uv.y));
    float topbar  = (1.0f - smoothstep(0.13f, 0.19f, abs(uv.x - 0.5f))) * (1.0f - smoothstep(0.07f, 0.12f, uv.y));
    float kfeed   = smoothstep(0.70f, 0.76f, uv.x) * (1.0f - smoothstep(0.20f, 0.27f, uv.y));
    float hp      = (1.0f - smoothstep(0.19f, 0.25f, uv.x)) * smoothstep(0.84f, 0.90f, uv.y);
    float ammo    = smoothstep(0.72f, 0.78f, uv.x) * smoothstep(0.80f, 0.87f, uv.y);
    float xhair   = 1.0f - smoothstep(0.025f, 0.055f, length(uv - 0.5f));
    float hud = saturate(max(max(max(radar, topbar), max(kfeed, hp)), max(ammo, xhair)));
    return 1.0f - hud;
}

float4 main(PS_IN i) : SV_Target {
    float3 col = gScene.Sample(gSampler, i.uv).rgb;

    // Integrate symmetric pairs around the current frame. Keep HUD regions sharp.
    if (p4.w > 0.5f) {
        float2 centered = i.uv - 0.5f;
        float dist = length(centered);
        float edge_mask = smoothstep(0.04f, 0.34f, dist);
        float hud_mask = hud_protection_mask(i.uv);
        float2 direction = (p4.xy * lerp(0.35f, 1.0f, edge_mask) + centered * (p4.z * edge_mask)) * hud_mask;
        float radius = length(direction / p2.zw);
        if (radius > 0.35f) {
            float3 sum = col * col;
            float total = 1.0f;
            float center_luma = luma709(col);
            int pairs = (int)clamp(ceil(radius * 0.85f), 3.0f, 12.0f);
            [loop] for (int tap = 1; tap <= pairs; ++tap) {
                float t = (float)tap / (float)pairs;
                float2 offset = direction * t;
                float3 a = gScene.SampleLevel(gSampler, saturate(i.uv + offset), 0).rgb;
                float3 b = gScene.SampleLevel(gSampler, saturate(i.uv - offset), 0).rgb;
                float w = exp(-2.5f * t * t);
                float wa = w / (1.0f + 1.5f * abs(luma709(a) - center_luma));
                float wb = w / (1.0f + 1.5f * abs(luma709(b) - center_luma));
                sum += a * a * wa + b * b * wb;
                total += wa + wb;
            }
            col = lerp(col, sqrt(sum / total), smoothstep(0.35f, 1.6f, radius));
        }
    }

    if (p6.y < 0.5f) {
        return float4(saturate(col), 1.0f);
    }

    float2 texel = p2.zw;

    // 1. NVIDIA Details: Sharpen (4-tap CAS-like unsharp)
    if (p2.y > 0.001f) {
        float3 n = gScene.Sample(gSampler, saturate(i.uv + float2(0.0f, -texel.y))).rgb;
        float3 s = gScene.Sample(gSampler, saturate(i.uv + float2(0.0f,  texel.y))).rgb;
        float3 e = gScene.Sample(gSampler, saturate(i.uv + float2( texel.x, 0.0f))).rgb;
        float3 w = gScene.Sample(gSampler, saturate(i.uv + float2(-texel.x, 0.0f))).rgb;
        float3 blur = (n + s + e + w) * 0.25f;
        col = saturate(col + (col - blur) * p2.y);
    }

    // 2. NVIDIA Details: Clarity, HDR Toning, Bloom (shared wide 4-tap neighborhood)
    if (abs(p5.z) > 0.001f || abs(p5.w) > 0.001f || p6.x > 0.001f) {
        float2 d1 = texel * 2.5f;
        float2 d2 = texel * 5.0f;
        float3 c1 = gScene.Sample(gSampler, saturate(i.uv + float2( d1.x,  d1.y))).rgb;
        float3 c2 = gScene.Sample(gSampler, saturate(i.uv + float2(-d1.x,  d1.y))).rgb;
        float3 c3 = gScene.Sample(gSampler, saturate(i.uv + float2( d1.x, -d1.y))).rgb;
        float3 c4 = gScene.Sample(gSampler, saturate(i.uv + float2(-d1.x, -d1.y))).rgb;
        float3 local_avg = (c1 + c2 + c3 + c4) * 0.25f;

        // Clarity: local midtone contrast
        if (abs(p5.z) > 0.001f) {
            float lm = luma709(col);
            float mid_mask = 1.0f - abs(lm * 2.0f - 1.0f);
            col = saturate(col + (col - local_avg) * (p5.z * 0.85f * (0.35f + 0.65f * mid_mask)));
        }

        // HDR Toning: local tone-mapping + micro-contrast
        if (abs(p5.w) > 0.001f) {
            float lm = max(luma709(local_avg), 0.001f);
            float target = pow(saturate(lm), 1.0f - p5.w * 0.35f);
            float gain = clamp(target / lm, 0.6f, 1.6f);
            col = saturate(col * lerp(1.0f, gain, abs(p5.w)) + (col - local_avg) * (p5.w * 0.28f));
        }

        // Bloom: soft bright-pass glow
        if (p6.x > 0.001f) {
            float3 b1 = gScene.Sample(gSampler, saturate(i.uv + float2( d2.x, 0.0f))).rgb;
            float3 b2 = gScene.Sample(gSampler, saturate(i.uv + float2(-d2.x, 0.0f))).rgb;
            float3 b3 = gScene.Sample(gSampler, saturate(i.uv + float2(0.0f,  d2.y))).rgb;
            float3 b4 = gScene.Sample(gSampler, saturate(i.uv + float2(0.0f, -d2.y))).rgb;
            float3 wide = (local_avg + (b1 + b2 + b3 + b4) * 0.25f) * 0.5f;
            float3 bright = max(wide - 0.62f, 0.0f);
            col = saturate(col + bright * (p6.x * 1.15f));
        }
    }

    // 3. Cinematic Nightmode shader pass (HUD-protected):
    //    - Deepens shadows & midtones into moonlight indigo while preserving bright lights.
    //    - Adds soft nocturnal bright-pass bloom so lamps, tracers, and fire glow naturally.
    if (p1.w > 0.001f) {
        float nm = saturate(p1.w);
        float hud_mask = hud_protection_mask(i.uv);
        float eff = nm * hud_mask;
        if (eff > 0.001f) {
            float3 orig = col;
            float l = luma709(saturate(orig));
            // Nonlinear moonlight curve: crush ambient shadows while keeping emissive highlights alive.
            float3 dark = pow(max(orig, 0.0f), lerp(1.0f, 1.38f, eff));
            float hi_preserve = smoothstep(0.52f, 0.96f, l);
            float dim = lerp(lerp(1.0f, 0.22f, eff), lerp(1.0f, 0.72f, eff), hi_preserve);
            dark *= dim;
            // Cool midnight split-toning: indigo shadows, cleaner silver-warm highlights.
            float3 shadow_tint = float3(0.74f, 0.84f, 1.16f);
            float3 hi_tint     = float3(0.98f, 0.96f, 1.04f);
            dark *= lerp(float3(1.0f, 1.0f, 1.0f), lerp(shadow_tint, hi_tint, hi_preserve), eff);
            // Subtle nocturnal bright-light bloom (4-tap wide halo around bright sources).
            float2 bo = texel * 6.0f;
            float3 glow_acc = max(orig - 0.56f, 0.0f);
            glow_acc += max(gScene.Sample(gSampler, saturate(i.uv + float2( bo.x,  bo.y))).rgb - 0.56f, 0.0f);
            glow_acc += max(gScene.Sample(gSampler, saturate(i.uv + float2(-bo.x,  bo.y))).rgb - 0.56f, 0.0f);
            glow_acc += max(gScene.Sample(gSampler, saturate(i.uv + float2( bo.x, -bo.y))).rgb - 0.56f, 0.0f);
            glow_acc += max(gScene.Sample(gSampler, saturate(i.uv + float2(-bo.x, -bo.y))).rgb - 0.56f, 0.0f);
            dark += glow_acc * (0.14f * eff);
            // Gentle filmic S-curve for crisp midnight contrast.
            float3 scurve = dark * dark * (3.0f - 2.0f * saturate(dark));
            col = lerp(dark, scurve, eff * 0.25f);
        }
    }

    // 4. NVIDIA Color: Tint Color + Tint Intensity
    if (p3.a > 0.001f) {
        float3 tinted = col * p3.rgb;
        col = lerp(col, tinted, saturate(p3.a));
    }

    // 5. NVIDIA Brightness/Contrast: Exposure
    col *= exp2(p0.x);

    // 6. NVIDIA Brightness/Contrast: Highlights & Shadows
    if (abs(p5.x) > 0.001f || abs(p5.y) > 0.001f) {
        float lm = luma709(saturate(col));
        float hi_mask = smoothstep(0.45f, 1.0f, lm);
        float sh_mask = 1.0f - smoothstep(0.0f, 0.55f, lm);
        col += col * (p5.x * 0.45f * hi_mask);
        col += (1.0f - saturate(col)) * (p5.y * 0.30f * sh_mask);
        col = max(col, 0.0f);
    }

    // 7. NVIDIA Color: Temperature (warm/cool) + Tint (magenta/green)
    col.r *= 1.0f + p1.x * 0.18f + p1.y * 0.08f;
    col.g *= 1.0f - p1.y * 0.14f;
    col.b *= 1.0f - p1.x * 0.18f + p1.y * 0.08f;

    // 8. NVIDIA Brightness/Contrast: Contrast around mid-grey
    col = (col - 0.5f) * p0.y + 0.5f;
    col = max(col, 0.0f);

    // 9. NVIDIA Color: Saturation & Vibrance
    float luma = luma709(col);
    float max_c = max(col.r, max(col.g, col.b));
    float min_c = min(col.r, min(col.g, col.b));
    float sat_mask = 1.0f - saturate(max_c - min_c);
    float total_sat = max(0.0f, p0.z + p0.w * sat_mask);
    col = lerp(float3(luma, luma, luma), col, total_sat);

    // 10. NVIDIA Brightness/Contrast: Gamma
    col = pow(saturate(col), max(0.2f, p1.z));

    // 11. Vignette
    if (p2.x > 0.001f) {
        float2 d = i.uv - 0.5f;
        float vig = saturate(1.0f - dot(d, d) * 2.2f * p2.x);
        col *= lerp(1.0f, vig, saturate(p2.x));
    }

    return float4(saturate(col), 1.0f);
}
