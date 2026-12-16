cbuffer BackdropParams : register(b0) {
    float4 Top;
    float4 Foot;
    float4 Shade;
    float4 CoverRect;
    float4 BaseAndTime;
    float4 FogDeep;
    float4 FogColor;
    float2 RectSize;
    float2 Image0Size;
    float  Bass;
    float3 _Pad;
};

Texture2D    tex0  : register(t0);
SamplerState samp0 : register(s0);

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

// Difference of two interleaved gradient noise samples gives triangular
// dither centered on zero, peak +/-1 8-bit code value.
float dither(float2 pixel) {
    float a = frac(52.9829189 * frac(dot(pixel, float2(0.06711056, 0.00583715))));
    float b = frac(52.9829189 * frac(dot(pixel + float2(17.0, 31.0), float2(-0.00583715, 0.06711056))));
    return a - b;
}

float grain(float2 pixel) {
    float3 p = frac(pixel.xyx * float3(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yzx + float3(33.33, 33.33, 33.33));
    return frac((p.x + p.y) * p.z) * 2.0 - 1.0;
}
