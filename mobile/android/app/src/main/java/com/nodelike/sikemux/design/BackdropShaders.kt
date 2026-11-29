package com.nodelike.sikemux.design

internal const val BACKDROP_GRAIN_AGSL = """
uniform float2 uSize;
uniform float uDensity;
uniform float uTime;
uniform half4 uInk;

float2 modulo2(float2 x, float y) {
    return x - y * floor(x / y);
}

float3 permute3(float3 x) {
    float3 v = (x * 34.0 + 1.0) * x;
    return v - 289.0 * floor(v / 289.0);
}

float snoise(float2 v) {
    const float4 c = float4(0.21132487, 0.36602542, -0.57735026, 0.024390243);
    float2 i = floor(v + dot(v, c.yy));
    float2 x0 = v - i + dot(i, c.xx);
    float2 i1 = (x0.x > x0.y) ? float2(1.0, 0.0) : float2(0.0, 1.0);
    float4 x12 = x0.xyxy + c.xxzz;
    x12.xy -= i1;
    i = modulo2(i, 289.0);
    float3 p = permute3(permute3(i.y + float3(0.0, i1.y, 1.0)) + i.x + float3(0.0, i1.x, 1.0));
    float3 m = max(0.5 - float3(dot(x0, x0), dot(x12.xy, x12.xy), dot(x12.zw, x12.zw)), 0.0);
    m = m * m;
    m = m * m;
    float3 x = 2.0 * fract(p * c.www) - 1.0;
    float3 h = abs(x) - 0.5;
    float3 ox = floor(x + 0.5);
    float3 a0 = x - ox;
    m *= 1.7928429 - 0.85373473 * (a0 * a0 + h * h);
    float3 g = float3(
        a0.x * x0.x + h.x * x0.y,
        a0.y * x12.x + h.y * x12.y,
        a0.z * x12.z + h.z * x12.w
    );
    return 130.0 * dot(m, g);
}

float bayer8(float2 cell) {
    float2 wrapped = fract(cell / 8.0) * 8.0;
    int x = int(clamp(wrapped.x, 0.0, 7.0));
    int y = int(clamp(wrapped.y, 0.0, 7.0));
    int a = x ^ y;
    int b = y;
    int v = (((a & 1) * 32) + ((b & 1) * 16) + ((a & 2) * 4) + ((b & 2) * 2) + ((a & 4) / 2) + ((b & 4) / 4));
    return float(v) / 64.0;
}

half4 main(float2 fragCoord) {
    float2 dp = fragCoord / max(uDensity, 1.0);
    float2 point = float2(dp.x, uSize.y - dp.y) - 0.5 * uSize;
    float t = 0.5 * uTime;
    float2 cell = point / 3.0;
    float2 pixelized = (floor(cell) + 0.5) * 3.0;
    float2 uv = ((pixelized / 2.4) + 0.5) * 0.001;
    float n = 0.5 * snoise(uv - float2(0.0, 0.3 * t)) + 0.5 * snoise(2.0 * uv + float2(0.0, 0.32 * t));
    float shape = smoothstep(0.3, 0.9, 0.5 + 0.5 * n);
    half lit = half(step(0.5, (shape + bayer8(cell)) - 0.5));
    half alpha = uInk.a * lit;
    return half4(uInk.rgb * alpha, alpha);
}
"""

internal const val BACKDROP_PICTURE_AGSL = """
uniform shader uAtlas;
uniform float2 uSize;
uniform float uDensity;
uniform float2 uAtlasSize;
uniform float uAspect;
uniform float uDotSize;
uniform float uPattern;
uniform float uContrast;
uniform float uBrightness;
uniform float uGlow;
uniform float uOwnColours;
uniform float uFull;
uniform float uStrength;
uniform half4 uDark;
uniform half4 uMiddle;
uniform half4 uLight;

float bayer8(float2 cell) {
    float2 wrapped = fract(cell / 8.0) * 8.0;
    int x = int(clamp(wrapped.x, 0.0, 7.0));
    int y = int(clamp(wrapped.y, 0.0, 7.0));
    int a = x ^ y;
    int b = y;
    int v = (((a & 1) * 32) + ((b & 1) * 16) + ((a & 2) * 4) + ((b & 2) * 2) + ((a & 4) / 2) + ((b & 4) / 4));
    return float(v) / 64.0;
}

float bayer4(float2 cell) {
    float2 wrapped = fract(cell / 4.0) * 4.0;
    int x = int(clamp(wrapped.x, 0.0, 3.0));
    int y = int(clamp(wrapped.y, 0.0, 3.0));
    int a = x ^ y;
    int b = y;
    int v = (((a & 1) * 8) + ((b & 1) * 4) + (a & 2) + ((b & 2) / 2));
    return float(v) / 16.0;
}

float bayer2(float2 cell) {
    float2 wrapped = fract(cell / 2.0) * 2.0;
    int x = int(clamp(wrapped.x, 0.0, 1.0));
    int y = int(clamp(wrapped.y, 0.0, 1.0));
    int v = (((x ^ y) * 2) + y);
    return float(v) / 4.0;
}

float thresholdAt(float2 cell, float pattern) {
    if (pattern > 6.0) return bayer8(cell);
    if (pattern > 3.0) return bayer4(cell);
    if (pattern > 1.0) return bayer2(cell);
    return fract(sin(dot(floor(cell), float2(12.9898, 78.233))) * 43758.547);
}

float2 pictureCover(float2 point, float2 size, float aspect) {
    float2 covered = max(size.x / aspect, size.y) * float2(aspect, 1.0);
    float2 at = (point / covered) + 0.5;
    return float2(at.x, 1.0 - at.y);
}

float2 inHalf(float2 at) {
    return clamp(at, 0.002, 0.998);
}

float pictureFade(float down) {
    if (down < 0.4) return mix(1.0, 0.45, down / 0.4);
    if (down < 0.76) return mix(0.45, 0.08, (down - 0.4) / 0.36);
    return mix(0.08, 0.0, min((down - 0.76) / 0.24, 1.0));
}

half4 main(float2 fragCoord) {
    float2 dp = fragCoord / max(uDensity, 1.0);
    float2 point = float2(dp.x, uSize.y - dp.y) - 0.5 * uSize;
    float2 dotted = (floor(point / uDotSize) + 0.5) * uDotSize;
    float2 uv = inHalf(pictureCover(dotted, uSize, uAspect));
    float2 picCoord = float2(uv.x * uAtlasSize.x, (uv.y * 0.5) * uAtlasSize.y);
    float3 texel = float3(uAtlas.eval(picCoord).rgb);

    float2 glowUv = inHalf(pictureCover(point, uSize, uAspect));
    float2 glowCoord = float2(glowUv.x * uAtlasSize.x, (0.5 + glowUv.y * 0.5) * uAtlasSize.y);
    float glowing = float(uAtlas.eval(glowCoord).r);

    float shown = (uFull > 0.5 ? 1.0 : pictureFade(dp.y / max(uSize.y, 1.0))) * uStrength;
    float2 cell = point / max(uDotSize, 1.0);
    float raw = dot(float3(0.2126, 0.7152, 0.0722), texel);
    float lum = clamp(((raw - 0.5) * (1.0 + uContrast) + 0.5) + 0.5 * uBrightness, 0.0, 1.0);
    float t = thresholdAt(cell, uPattern);
    float3 own = texel / max(raw, 0.04);

    float3 colour;
    float opacity;
    if (uOwnColours > 0.5) {
        float steps = floor(clamp(lum + (t - 0.5) / 4.0, 0.0, 1.0) * 4.0 + 0.5) / 4.0;
        colour = own * steps;
        opacity = steps;
    } else {
        float along = lum * 2.0;
        float lower = min(floor(along), 1.0);
        float chosen = lower + step(t, along - lower);
        half4 picked = chosen < 0.5 ? uDark : (chosen < 1.5 ? uMiddle : uLight);
        colour = float3(picked.rgb);
        opacity = picked.a > 0.0 ? 1.0 : 0.0;
    }

    float3 tint = uOwnColours > 0.5 ? own : float3(uMiddle.rgb);
    float glowed = glowing * uGlow;
    float3 lit = colour * opacity + tint * glowed;
    float alpha = clamp(opacity + glowed, 0.0, 1.0) * shown;
    return half4(min(lit * shown, float3(alpha)), alpha);
}
"""
