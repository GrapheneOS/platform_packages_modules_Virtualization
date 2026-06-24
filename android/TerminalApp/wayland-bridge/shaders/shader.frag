#version 460

layout(location = 0) in vec2 fs_uv;

layout(location = 0) out vec4 fs_out;

// Texture definition
layout(set=0, binding=1) uniform texture2D window_texture;
layout(set=0, binding=2) uniform sampler window_sampler;

void main()
{
  fs_out = texture(sampler2D(window_texture, window_sampler), fs_uv);
  //fs_out = vec4(1.0, 0.0, 0.0, 1.0);
}
