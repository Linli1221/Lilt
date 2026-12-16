float2 rotate2d(float2 p, float angle) {
    float s = sin(angle);
    float c = cos(angle);
    return float2(c * p.x - s * p.y, s * p.x + c * p.y);
}

float3 coverAt(float2 p, float2 size) {
    float2 halfTexel = float2(0.5, 0.5) / size;
    float2 uv = clamp(p + float2(0.5, 0.5), halfTexel, float2(1.0, 1.0) - halfTexel);
    return tex0.SampleLevel(samp0, uv, 0.0).rgb;
}

float glowPool(float2 p, float t, float phase) {
    float2 center = float2(0.35 * sin(0.36 * t + phase), 0.28 * sin(0.29 * t + 2.0 * phase));
    float2 d = (p - center) / float2(0.33, 0.39);
    return exp(-dot(d, d));
}

float3 rotateHue(float3 c, float angle) {
    float3 gray = dot(c, float3(1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0)).xxx;
    return gray + (c - gray) * cos(angle) + (c.yzx - c.zxy) * (0.5773502692 * sin(angle));
}

float3 fitChroma(float3 mid, float3 delta, float vivid, float3 baseColor) {
    float3 floorColor = max(baseColor * 0.50, mid * 0.38) * vivid;
    float3 ceilColor = lerp(float3(1.0, 1.0, 1.0), float3(0.88, 0.88, 0.88), vivid);
    float3 down = (mid - floorColor) / max(-delta, float3(0.0001, 0.0001, 0.0001));
    float3 up = (ceilColor - mid) / max(delta, float3(0.0001, 0.0001, 0.0001));
    float3 k = min(down, up);
    return mid + min(1.0, min(k.r, min(k.g, k.b))) * delta;
}

float4 main(PSIn input) : SV_Target {
    float2 pos = input.uv * RectSize;
    float2 uv = pos / max(RectSize, float2(1.0, 1.0));
    float3 c = lerp(Top.rgb, Foot.rgb, uv.y);

    if (Image0Size.x > 0.0 && Image0Size.y > 0.0) {
        float t = BaseAndTime.w;
        float2 p = uv - float2(0.5, 0.5);
        float2 warp = 0.09 * float2(sin(4.0 * p.y + 0.34 * t), cos(4.0 * p.x - 0.31 * t));
        float3 base = coverAt(rotate2d(0.91 * p + warp, 0.23 * t), Image0Size);
        float a = glowPool(p, t, 0.3);
        float b = glowPool(p, t, 2.4);
        float d = glowPool(p, t, 4.5);
        float poolWeight = a + b + d;
        float lumField = 1.0 - (1.0 - a) * (1.0 - b) * (1.0 - d);
        float sweep = 0.22 * t;
        float3 warm = coverAt(rotate2d(float2(0.32, 0.0), 0.3 + sweep), Image0Size);
        float3 anchor = coverAt(rotate2d(float2(0.32, 0.0), 2.4 + sweep), Image0Size);
        float3 cool = coverAt(rotate2d(float2(0.32, 0.0), 4.5 + sweep), Image0Size);

        float3 one = float3(1.0, 1.0, 1.0);
        float3 cover = one - (one - base) * (one - 0.55 * a * warm) * (one - 0.55 * b * anchor) * (one - 0.55 * d * cool);

        float3 lumaWeights = float3(0.2126, 0.7152, 0.0722);
        float luma = dot(cover, lumaWeights);
        float3 delta = cover - luma.xxx;
        float maxC = max(cover.r, max(cover.g, cover.b));
        float minC = min(cover.r, min(cover.g, cover.b));
        float chroma = maxC - minC;
        float sat = chroma / max(maxC, 0.001);

        float vivid = smoothstep(0.34, 0.88, chroma) * smoothstep(0.38, 0.85, sat);
        float green = max(cover.g - max(0.65 * cover.r, 0.85 * cover.b), 0.0);
        float yellow = max(min(cover.r, cover.g) - cover.b, 0.0);
        float harsh = (0.65 * green + 0.50 * yellow) * vivid;

        float glare = vivid * smoothstep(0.25, 0.85, luma);
        float restraint = 1.0 - 0.24 * glare - 0.14 * harsh * luma;
        float shadow = (1.0 - lumField) * (1.0 - luma * luma * (1.0 - 0.65 * vivid));
        float tone = 0.44 * luma * (1.45 - 0.45 * luma);
        tone *= restraint * (1.0 - 0.42 * vivid * shadow);
        float gain = 0.88 / (1.0 + 1.50 * vivid + 1.05 * harsh);
        float angle = vivid * lerp(-0.15, (0.18 * a - 0.23 * d) / max(poolWeight, 0.001), lumField);
        delta = rotateHue(delta, angle);
        delta -= dot(delta, lumaWeights).xxx;
        c = fitChroma(BaseAndTime.xyz + tone.xxx, gain * delta, vivid, BaseAndTime.xyz);
    }

    c = lerp(c, Shade.rgb, Shade.a * smoothstep(0.62, 1.0, uv.y));
    c = lerp(c, Shade.rgb, 0.06 * smoothstep(0.25, 0.75, length(uv - float2(0.5, 0.5))));

    float2 pixel = floor(input.pos.xy);
    float n = dither(pixel) + 2.0 * grain(pixel);
    return float4(saturate(c + n / 255.0), 1.0);
}
