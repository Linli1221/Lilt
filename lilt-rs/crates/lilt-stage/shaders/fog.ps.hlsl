float hash21(float2 p) {
    return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453);
}

float noise2d(float2 p) {
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    float a = hash21(i);
    float b = hash21(i + float2(1.0, 0.0));
    float c = hash21(i + float2(0.0, 1.0));
    float d = hash21(i + float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float fbm(float2 p) {
    float v = 0.0;
    float amp = 0.5;
    [unroll]
    for (int i = 0; i < 5; i++) {
        v += amp * noise2d(p);
        p = p * 2.03 + float2(1.7, 9.2);
        amp *= 0.5;
    }
    return v;
}

float4 main(PSIn input) : SV_Target {
    float2 size = max(RectSize, float2(1.0, 1.0));
    float2 pos = input.uv * size;
    float2 uv = pos / size;
    float2 p = pos / size.y * 2.4;
    float t = BaseAndTime.w;
    float2 rise = float2(0.0, t * 0.1);
    float2 q = float2(
        fbm(p + rise + float2(0.0, t * 0.04)),
        fbm(p + rise + float2(5.2, 1.3) - float2(t * 0.05, 0.0))
    );
    float f = fbm(p + rise + 0.9 * q);
    float bank = fbm(p * 0.45 + rise * 0.6 + float2(3.7, 0.0));
    float cloud = smoothstep(0.3 - 0.06 * Bass, 0.78, f) * (0.45 + 0.75 * smoothstep(0.3, 0.65, bank));
    float m = smoothstep(-0.1, 0.4, uv.y) * (1.0 - 0.5 * smoothstep(0.65, 1.0, uv.y));
    float3 c = lerp(FogDeep.rgb, FogColor.rgb, min(cloud * m * (0.85 + 0.35 * Bass), 1.0));

    float g = length((uv - float2(0.5, 0.42)) * float2(1.0, 1.25));
    c *= 1.08 - 0.45 * smoothstep(0.2, 0.85, g);

    float cell = max(size.y / 22.0, 1.0);
    float2 sp = (pos + float2(0.0, t * cell * 0.9)) / cell;
    float2 id = floor(sp);
    float h = hash21(id + float2(3.1, 7.7));
    if (h > 0.93) {
        float2 at = float2(hash21(id + float2(1.3, 2.9)), hash21(id + float2(8.1, 4.3))) * 0.8 + 0.1;
        float d = length((frac(sp) - at) * cell) / max(cell * 0.05, 0.7);
        float glint = 0.5 + 0.5 * sin(t * (1.5 + 2.0 * h) + h * 40.0);
        c += float3(0.75, 0.82, 1.0) * exp(-d * d) * glint * (0.25 + 0.3 * m);
    }

    return float4(saturate(c + dither(floor(input.pos.xy)) / 255.0), 1.0);
}
