
This file houses the definitions for the rendering of window images on to the swapchains.

For the purposes of this explanation, a window represents a top level UI based window. However,
even the top level window will have a image associated with it that will need to be rendered.

A vertex buffer containing a "unit" square definition will be created early on in
the initialization process. In order to render a window image, this unit square is
drawn with the appropriate information for each image.

The uniform contains information about the top level window and its size. This, and the instance
information is used by the vertex shader to generate the final vertex and texture coordinates.

The instance structure contains the information about a particular window image (even the top level).
This contains the x,y position on the top level window "canvas", the target width and height and
the associated texture coordinates. Manipulation of the texture coordinates by the host software
will allow for both viewporting and transformation (90, 270 rotation, etc.).

The roles each buffer plays:

Vertex Buffer:
We can make the unit square definition static, by making some small deviations from the usual case
of specifying texture coordinates directly within the vertex buffer.

The desired texture co-ordinates used for sampling a window image will be provided in the instance
data. These are provided as two sets of 2D co-ordinates (u0,v0) and (u1, v1). Set 0 (u0, v0) provides
the coordinates of the top left corner of the output square, Set 1 (u1, v1) provides the bottom
right corner of the output square. The coordiates for the other 2 corners will be a combination
of the components provided in in the instance data.

Rather than provide the direct co-ordinates, each co-ordinate set will provide a "index" into each (2 for u, 2 for v).
For each vertex input, the incoming texture co-ordinates will in fact be indicies. For example:

If vertex_u = 0 then use u0, else use u1
If vertex_v = 0 then use v0, else use v1

This allows the vertex buffer to be a set once and forget. Regardless of any host manipulation of the
texture coordinates. It can then be used indefinitely without modification.

The square will make use of two triangles, defined by 4 verticies with a triangle fan
topology. Each vertex will be defined by 2 f32's for position and either 2 f32's or 2 u32's
for the texture coordinates.

This makes 4x32-bits for each vertex => 16 bytes per vertex for a total of 64 bytes.
This buffer will be used as vertex input.

Uniform Buffer:
The uniform buffer will contain information for the top level window that will be used
as the rendering destination. This information will be used by the vertex shader to
generate the necessary vertex data (in normalized device coordinates or NDC) to render
an appropriately sized rectangle. This buffer may contain subpixel constants if there are
cases in which the vertex data will need to be corrected for any issues that occur.
This buffer will be bound through a descriptor set.

Instance Buffer:
The instance buffer will contain information pertaining to the image currently being
rendered. This, in addition to the top level window constants in the uniform buffer
will be used to generate the vertex and texture coordinates.
It will contain the X and Y position, in pixels, the width and height in pixels and
the desired texture co-ordinates at the top left and bottom right corners of the rectangle.
This buffer will be used as an instanced vertex input, with an instance step rate.