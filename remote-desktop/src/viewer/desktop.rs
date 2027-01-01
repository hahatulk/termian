#[cfg(target_os = "android")]
use crate::egui::ColorImage;
#[cfg(not(target_os = "android"))]
use eframe::{
    egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions},
    glow::{self, HasContext},
};

pub struct Patch {
    pub pos: [usize; 2],
    pub size: [usize; 2],
    pub bytes: Vec<u8>,
}

pub(super) enum Frame {
    Image(ColorImage),
    Desktop {
        size: [usize; 2],
        patches: Vec<Patch>,
    },
}

#[cfg(not(target_os = "android"))]
pub(super) enum Texture {
    Image(TextureHandle),
    Desktop {
        id: TextureId,
        name: glow::Texture,
        size: [usize; 2],
    },
}

#[cfg(not(target_os = "android"))]
impl Texture {
    pub fn id(&self) -> TextureId {
        match self {
            Self::Image(tex) => tex.id(),
            Self::Desktop { id, .. } => *id,
        }
    }

    pub fn size(&self) -> [usize; 2] {
        match self {
            Self::Image(tex) => tex.size(),
            Self::Desktop { size, .. } => *size,
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Frame {
    pub fn upload(
        self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        texture: &mut Option<Texture>,
    ) -> Result<(), String> {
        match self {
            Self::Image(image) => {
                let options = TextureOptions::LINEAR;
                if let Some(Texture::Image(tex)) = texture {
                    tex.set(image, options);
                } else {
                    *texture = Some(Texture::Image(ctx.load_texture("desktop", image, options)));
                }
            }
            Self::Desktop { size, patches } => {
                let gl = frame.gl().ok_or("OpenGL is unavailable.")?.clone();
                if texture.is_none() {
                    let name = unsafe { gl.create_texture()? };
                    let id = frame.register_native_glow_texture(name);
                    *texture = Some(Texture::Desktop {
                        id,
                        name,
                        size: [0, 0],
                    });
                }
                if let Some(Texture::Desktop {
                    name,
                    size: current,
                    ..
                }) = texture
                {
                    upload(&gl, *name, *current, size, &patches)?;
                    *current = size;
                }
            }
        }
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
fn upload(
    gl: &glow::Context,
    name: glow::Texture,
    current: [usize; 2],
    size: [usize; 2],
    patches: &[Patch],
) -> Result<(), String> {
    if current != size && !matches!(patches, [patch] if patch.pos == [0, 0] && patch.size == size) {
        return Err("Missing the first frame at the new RDP resolution.".into());
    }
    for patch in patches {
        let [w, h] = patch.size;
        if patch.pos[0] + w > size[0]
            || patch.pos[1] + h > size[1]
            || patch.bytes.len() != w * h * 4
        {
            return Err("Invalid RDP image region.".into());
        }
    }
    let version = gl.version();
    let swizzle = if version.is_embedded {
        version.major >= 3
    } else {
        (version.major, version.minor) >= (3, 3)
    };
    let format = if swizzle { glow::RGBA } else { glow::BGRA };
    let target = glow::TEXTURE_2D;
    unsafe {
        gl.bind_texture(target, Some(name));
        if current != size {
            let srgb = (version.is_embedded && version.major >= 3)
                || gl.supported_extensions().iter().any(|e| e.contains("sRGB"));
            let internal = match (srgb, swizzle) {
                (true, true) => glow::SRGB8_ALPHA8,
                (false, true) => glow::RGBA8,
                (true, false) => glow::SRGB8,
                (false, false) => glow::RGB8,
            };
            gl.tex_parameter_i32(target, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(target, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            if swizzle {
                gl.tex_parameter_i32(target, glow::TEXTURE_SWIZZLE_R, glow::BLUE as i32);
                gl.tex_parameter_i32(target, glow::TEXTURE_SWIZZLE_B, glow::RED as i32);
                gl.tex_parameter_i32(target, glow::TEXTURE_SWIZZLE_A, glow::ONE as i32);
            }
            gl.tex_image_2d(
                target,
                0,
                internal as i32,
                size[0] as i32,
                size[1] as i32,
                0,
                format,
                glow::UNSIGNED_BYTE,
                None,
            );
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        for patch in patches {
            let [x, y] = patch.pos;
            let [w, h] = patch.size;
            gl.tex_sub_image_2d(
                target,
                0,
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                format,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(&patch.bytes),
            );
        }
        gl.bind_texture(target, None);
        let error = gl.get_error();
        if error != glow::NO_ERROR {
            return Err(format!(
                "Could not display the RDP desktop (OpenGL {error:#x})."
            ));
        }
    }
    Ok(())
}
