#version 460

// Per-vertex specification from the vertex input
layout(location = 0) in vec2  position;
layout(location = 1) in uvec2 uv_indicies;

// Per instance specification used on a
// per window image basis.
layout(location = 2) in ivec4  xy_wh;
layout(location = 3) in vec4   u0v0_u1v1;

layout(location = 0) out vec2 fs_uv;

layout(set=0, binding=0) uniform per_window {
  float one_over_view_x;
  float one_over_view_y;
  float two_over_view_x;
  float two_over_view_y;

  float viewport_x;
  float viewport_y;
  float pad_0;
  float pad_1;
};

void main()
{
  // Scale the unit square (accordingly with the provided viewport width and height)
  // Position it after the scaling
  vec2 position_scale_factors = vec2(one_over_view_x * xy_wh.z, one_over_view_y * xy_wh.w);
  vec2 scaled_position = position * position_scale_factors;

  // Translate the position so the top left corner of the square is (0, 0)
  scaled_position = scaled_position + position_scale_factors;

  // Position it accordingly within the NDC grid
  vec2 position_translate = vec2(-1.0, -1.0) + vec2(two_over_view_x * xy_wh.x, two_over_view_y * xy_wh.y);
  vec2 final_ndc_position = position_translate + scaled_position;

  // Do the texture coordinate position indexing
  float u = uv_indicies.x == 0 ? u0v0_u1v1.x : u0v0_u1v1.z;
  float v = uv_indicies.y == 0 ? u0v0_u1v1.y : u0v0_u1v1.w;

  gl_Position = vec4(final_ndc_position.x, final_ndc_position.y, 0.2, 1.0);
  fs_uv = vec2(u, v);
}
