//! Lit, depth-tested triangle meshes, for 3D content inside a window.
//!
//! A mesh is painted with [`Window::paint_mesh`](crate::Window::paint_mesh).
//! The application transforms and projects its model itself, then hands over
//! triangles whose vertices carry a position in the mesh's bounds, a depth,
//! a normal and a color. Each renderer rasterizes them into a multisampled
//! texture of their own, with a depth buffer so that intersecting surfaces
//! hide each other correctly, lights every pixel, and composites the result
//! at the mesh's place in the scene. The texture is antialiased, so edges
//! stay smooth while the model turns.

use crate::{Bounds, ContentMask, Corners, DrawOrder, Rgba, ScaledPixels};
use std::sync::Arc;

/// The number of samples per pixel that meshes are rasterized with.
pub const MESH_SAMPLE_COUNT: u32 = 4;

/// One vertex of a [`Mesh`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct MeshVertex {
    /// The position in logical pixels from the mesh's origin, the depth from
    /// 0 (nearest) to 1 (farthest), and 1.
    pub position: [f32; 4],
    /// The unit normal in view space, where x points right, y down and z
    /// towards the viewer, and 0.
    pub normal: [f32; 4],
    /// The sRGB color, with straight alpha.
    pub color: [f32; 4],
}

impl MeshVertex {
    /// A vertex at `(x, y)` logical pixels from the mesh's origin, at `depth`,
    /// facing along `normal`, in `color`.
    pub fn new(x: f32, y: f32, depth: f32, normal: [f32; 3], color: Rgba) -> Self {
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
            .sqrt()
            .max(f32::EPSILON);
        Self {
            position: [x, y, depth.clamp(0., 1.), 1.],
            normal: [
                normal[0] / length,
                normal[1] / length,
                normal[2] / length,
                0.,
            ],
            color: [color.r, color.g, color.b, color.a],
        }
    }
}

/// Triangles to rasterize: vertices and the indices of each triangle's
/// three corners.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    /// The vertices.
    pub vertices: Vec<MeshVertex>,
    /// Three indices into `vertices` per triangle.
    pub indices: Vec<u32>,
}

impl Mesh {
    /// Whether the mesh has no complete triangle.
    pub fn is_empty(&self) -> bool {
        self.indices.len() < 3 || self.vertices.is_empty()
    }

    /// The vertices as bytes, for uploading.
    pub fn vertex_bytes(&self) -> &[u8] {
        // SAFETY: `MeshVertex` is `repr(C)` and holds only `f32`s, so it has
        // no padding and every byte is initialized.
        unsafe {
            std::slice::from_raw_parts(
                self.vertices.as_ptr().cast::<u8>(),
                std::mem::size_of_val(self.vertices.as_slice()),
            )
        }
    }

    /// The whole triangles' indices as bytes, for uploading.
    pub fn index_bytes(&self) -> &[u8] {
        let indices = &self.indices[..self.indices.len() / 3 * 3];
        // SAFETY: `u32` has no padding and every byte is initialized.
        unsafe {
            std::slice::from_raw_parts(
                indices.as_ptr().cast::<u8>(),
                std::mem::size_of_val(indices),
            )
        }
    }

    /// The number of indices that make whole triangles.
    pub fn index_count(&self) -> u32 {
        (self.indices.len() / 3 * 3) as u32
    }
}

/// How a mesh is lit: one directional light, ambient light, and a Fresnel
/// rim light that brightens surfaces seen edge-on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshLighting {
    /// The direction towards the light, in view space.
    pub direction: [f32; 3],
    /// The light that reaches every surface, from 0 to 1.
    pub ambient: f32,
    /// How strongly surfaces facing the light are lit, from 0 to 1.
    pub diffuse: f32,
    /// How bright the specular highlight is.
    pub specular: f32,
    /// How tight the specular highlight is: larger is shinier.
    pub shininess: f32,
    /// How bright surfaces seen edge-on become.
    pub rim: f32,
}

impl Default for MeshLighting {
    fn default() -> Self {
        Self {
            direction: [-0.4, -0.6, 0.7],
            ambient: 0.35,
            diffuse: 0.65,
            specular: 0.4,
            shininess: 32.,
            rim: 0.25,
        }
    }
}

/// A mesh in the scene, in device pixels.
#[derive(Clone, Debug)]
pub struct PaintMesh {
    /// The mesh's position among the scene's other primitives.
    pub order: DrawOrder,
    /// Where the mesh is drawn. Vertex positions are relative to its origin.
    pub bounds: Bounds<ScaledPixels>,
    /// The clip applied to the mesh.
    pub content_mask: ContentMask<ScaledPixels>,
    /// Rounds the corners of the area the mesh is drawn in.
    pub corner_radii: Corners<ScaledPixels>,
    /// The triangles.
    pub mesh: Arc<Mesh>,
    /// How the triangles are lit.
    pub lighting: MeshLighting,
    /// The window's scale factor, which scales the vertex positions.
    pub scale_factor: f32,
}

impl PaintMesh {
    /// The size of the texture the mesh is rasterized into, in device pixels.
    pub fn texture_size(&self) -> (u32, u32) {
        (
            self.bounds.size.width.0.ceil().max(1.) as u32,
            self.bounds.size.height.0.ceil().max(1.) as u32,
        )
    }

    /// The values the mesh shaders read while rasterizing.
    pub fn uniforms(&self) -> MeshUniforms {
        let (width, height) = self.texture_size();
        let light = &self.lighting;
        let [x, y, z] = light.direction;
        let length = (x * x + y * y + z * z).sqrt().max(f32::EPSILON);
        MeshUniforms {
            viewport: [width as f32, height as f32, self.scale_factor, 0.],
            light: [x / length, y / length, z / length, light.ambient],
            material: [
                light.diffuse,
                light.specular,
                light.shininess.max(1.),
                light.rim,
            ],
        }
    }

    /// The values the composite shaders read while placing the rasterized
    /// mesh in the window.
    pub fn composite_uniforms(&self) -> MeshCompositeUniforms {
        let bounds = self.bounds;
        let mask = self.content_mask.bounds;
        let radii = &self.corner_radii;
        MeshCompositeUniforms {
            bounds: [
                bounds.origin.x.0,
                bounds.origin.y.0,
                bounds.size.width.0,
                bounds.size.height.0,
            ],
            content_mask: [
                mask.origin.x.0,
                mask.origin.y.0,
                mask.size.width.0,
                mask.size.height.0,
            ],
            corner_radii: [
                radii.top_left.0,
                radii.top_right.0,
                radii.bottom_right.0,
                radii.bottom_left.0,
            ],
        }
    }
}

/// The values the mesh shaders read while rasterizing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct MeshUniforms {
    /// The texture's width and height in device pixels, and the scale factor.
    pub viewport: [f32; 4],
    /// The unit direction towards the light, and the ambient light.
    pub light: [f32; 4],
    /// The diffuse and specular strengths, the shininess and the rim light.
    pub material: [f32; 4],
}

/// The values the mesh composite shaders read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct MeshCompositeUniforms {
    /// Where the mesh is drawn: origin and size.
    pub bounds: [f32; 4],
    /// The clip: origin and size.
    pub content_mask: [f32; 4],
    /// The corner radii: top left, top right, bottom right, bottom left.
    pub corner_radii: [f32; 4],
}

macro_rules! uniform_bytes {
    ($($type:ty),*) => {$(
        impl $type {
            /// The struct as bytes, for uploading.
            pub fn as_bytes(&self) -> &[u8] {
                // SAFETY: the struct is `repr(C)` and holds only `f32`s, so it
                // has no padding and every byte is initialized.
                unsafe {
                    std::slice::from_raw_parts(
                        (self as *const Self).cast::<u8>(),
                        std::mem::size_of::<Self>(),
                    )
                }
            }
        }
    )*};
}

uniform_bytes!(MeshUniforms, MeshCompositeUniforms);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_normals_are_unit_length() {
        let vertex = MeshVertex::new(1., 2., 0.5, [0., 3., 4.], Rgba::default());
        assert_eq!(vertex.normal, [0., 0.6, 0.8, 0.]);
    }

    #[test]
    fn partial_triangles_are_left_out() {
        let mesh = Mesh {
            vertices: vec![MeshVertex::default(); 3],
            indices: vec![0, 1, 2, 0],
        };
        assert_eq!(mesh.index_count(), 3);
        assert_eq!(mesh.index_bytes().len(), 12);
        assert!(!mesh.is_empty());
    }

    #[test]
    fn uniforms_have_no_padding() {
        assert_eq!(std::mem::size_of::<MeshVertex>(), 48);
        assert_eq!(std::mem::size_of::<MeshUniforms>(), 48);
        assert_eq!(std::mem::size_of::<MeshCompositeUniforms>(), 48);
    }
}
