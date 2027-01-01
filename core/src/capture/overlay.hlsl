// Blends an image, see-through parts included, onto the two halves of a video picture: brightness, then colour.
// Built once into the .cso files beside it:
//   fxc /T vs_4_0 /E vs /O3 /Fo overlay_vs.cso overlay.hlsl   (and ps_4_0 for y and uv)
Texture2D image : register(t0);
SamplerState smooth : register(s0);
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint i : SV_VertexID) {
    V o;
    o.uv = float2(i == 1 ? 2 : 0, i == 2 ? 2 : 0);
    o.at = float4(o.uv.x * 2 - 1, 1 - o.uv.y * 2, 0, 1);
    return o;
}
// The image's colours are already multiplied by how solid they are. Rec. 709, 16 to 235.
float4 y(V v) : SV_Target {
    float4 c = image.Sample(smooth, v.uv);
    return float4(dot(c.rgb, float3(.2126, .7152, .0722)) * 219 / 255 + c.a * 16 / 255, 0, 0, c.a);
}
float4 uv(V v) : SV_Target {
    float4 c = image.Sample(smooth, v.uv);
    return float4(dot(c.rgb, float3(-.1146, -.3854, .5)) * 224 / 255 + c.a * 128 / 255, dot(c.rgb, float3(.5, -.4542, -.0458)) * 224 / 255 + c.a * 128 / 255, 0, c.a);
}
