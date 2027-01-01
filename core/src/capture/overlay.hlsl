// Blends a picture, see-through parts included, onto the two halves of a video picture: brightness, then colour.
// Built once into the .cso files beside it:
//   fxc /T vs_4_0 /E vs /O3 /Fo overlay_vs.cso overlay.hlsl   (and ps_4_0 for y and uv)
//   with /Qstrip_reflect /Qstrip_debug
Texture2D image : register(t0);
SamplerState smooth : register(s0);
cbuffer Mix : register(b0) { float3 key; float reach; float soft; float luma; float strength; float solid; }
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint i : SV_VertexID) {
    V o;
    o.uv = float2(i == 1 ? 2 : 0, i == 2 ? 2 : 0);
    o.at = float4(o.uv.x * 2 - 1, 1 - o.uv.y * 2, 0, 1);
    return o;
}
static const float3 Y = float3(.2126, .7152, .0722), U = float3(-.1146, -.3854, .5), W = float3(.5, -.4542, -.0458);
// The picture's colours, already multiplied by how solid they are, without its background.
float4 see(float2 uv) {
    float4 c = image.Sample(smooth, uv);
    c.a = max(c.a, solid);
    if (reach >= 0) {
        float3 d = c.rgb / max(c.a, .001) - key;
        float a = saturate((length(float3(dot(d, Y) * luma, dot(d, U), dot(d, W))) - reach) / soft);
        // An edge is part background. Taking that part out leaves no rim of the old colour.
        c = float4(clamp(c.rgb - (1 - a) * key * c.a, 0, a * c.a), a * c.a);
    }
    return c * strength;
}
// Rec. 709, 16 to 235.
float4 y(V v) : SV_Target {
    float4 c = see(v.uv);
    return float4(dot(c.rgb, Y) * 219 / 255 + c.a * 16 / 255, 0, 0, c.a);
}
float4 uv(V v) : SV_Target {
    float4 c = see(v.uv);
    return float4(dot(c.rgb, U) * 224 / 255 + c.a * 128 / 255, dot(c.rgb, W) * 224 / 255 + c.a * 128 / 255, 0, c.a);
}
