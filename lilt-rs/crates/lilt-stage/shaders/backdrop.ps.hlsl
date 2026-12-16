float4 main(PSIn input) : SV_Target {
    float2 pos = input.uv * RectSize;
    float2 uv = pos / max(RectSize, float2(1.0, 1.0));
    float3 c = lerp(Top.rgb, Foot.rgb, uv.y);

    if (Image0Size.x > 0.0 && Image0Size.y > 0.0) {
        float2 cw = max(CoverRect.zw, float2(1.0, 1.0));
        float2 at = (pos - CoverRect.xy) / cw;
        float3 body = tex0.SampleLevel(samp0, clamp(at, float2(0.0, 0.0), float2(1.0, 1.0)), 0.0).rgb;
        float3 wide = tex0.SampleLevel(samp0, uv * 0.9 + float2(0.05, 0.05), 0.0).rgb;
        float3 cover = saturate(lerp(body, wide, 0.18));
        float luma = dot(cover, float3(0.2126, 0.7152, 0.0722));
        float tone = 0.44 * luma * (1.45 - 0.45 * luma);
        c = BaseAndTime.xyz + tone.xxx + 0.38 * (cover - luma.xxx);
    }

    c = lerp(c, Shade.rgb, Shade.a * smoothstep(0.62, 1.0, uv.y));
    c = lerp(c, Shade.rgb, 0.06 * smoothstep(0.25, 0.75, length(uv - float2(0.5, 0.5))));

    float2 pixel = floor(input.pos.xy);
    float n = dither(pixel) + 2.0 * grain(pixel);
    return float4(saturate(c + n / 255.0), 1.0);
}
