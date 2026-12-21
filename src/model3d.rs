//! Pure-CPU 3D asset support for previews: minimal OBJ, GLB (glTF 2 binary) and
//! FBX (binary + ASCII) geometry parsing, plus a small software rasterizer that
//! produces RGBA thumbnails for the preview panel.
//!
//! No GPU or OpenGL context is used. Lists are bounded (file size, vertex and
//! triangle caps) so previewing a hostile or huge model fails cleanly instead
//! of exhausting memory.

use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;

pub const MODEL_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_VERTICES: usize = 400_000;
pub const MAX_TRIANGLES: usize = 800_000;
pub const THUMB_WIDTH: u32 = 512;
pub const THUMB_HEIGHT: u32 = 384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFormat {
    Glb,
    Obj,
    Fbx,
}

impl ModelFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "glb" => Some(ModelFormat::Glb),
            "obj" => Some(ModelFormat::Obj),
            "fbx" => Some(ModelFormat::Fbx),
            _ => None,
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }

    pub fn label(self) -> &'static str {
        match self {
            ModelFormat::Glb => "GLB",
            ModelFormat::Obj => "OBJ",
            ModelFormat::Fbx => "FBX",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

impl Mesh {
    pub fn new(vertices: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) -> Result<Self, String> {
        if vertices.len() > MAX_VERTICES {
            return Err(format!(
                "Model is too complex for the preview (more than {MAX_VERTICES} vertices)"
            ));
        }
        if triangles.len() > MAX_TRIANGLES {
            return Err(format!(
                "Model is too complex for the preview (more than {MAX_TRIANGLES} triangles)"
            ));
        }
        if vertices.is_empty() || triangles.is_empty() {
            return Err("No 3D geometry found".to_string());
        }
        if vertices
            .iter()
            .any(|vertex| vertex.iter().any(|value| !value.is_finite()))
        {
            return Err("Model contains invalid coordinates".to_string());
        }
        let count = vertices.len() as u32;
        if triangles
            .iter()
            .any(|triangle| triangle.iter().any(|index| *index >= count))
        {
            return Err("Model references a missing vertex".to_string());
        }
        Ok(Mesh {
            vertices,
            triangles,
        })
    }

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }
}

/// Load and parse a model from disk, enforcing the preview byte cap.
pub fn load_mesh(path: &Path, format: ModelFormat) -> Result<Mesh, String> {
    let meta = fs::metadata(path).map_err(|err| format!("Couldn't read model: {err}"))?;
    if meta.len() > MODEL_MAX_BYTES {
        return Err(format!(
            "Model is too large to preview ({})",
            crate::format::human_size(meta.len())
        ));
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .and_then(|mut file| file.read_to_end(&mut data))
        .map_err(|err| format!("Couldn't read model: {err}"))?;
    parse_mesh(&data, format)
}

pub fn parse_mesh(data: &[u8], format: ModelFormat) -> Result<Mesh, String> {
    match format {
        ModelFormat::Obj => parse_obj(&String::from_utf8_lossy(data)),
        ModelFormat::Glb => parse_glb(data),
        ModelFormat::Fbx => parse_fbx(data),
    }
}

/// Parse a model, render an RGBA thumbnail and build its caption line.
pub fn render_preview(
    path: &Path,
    format: ModelFormat,
    width: u32,
    height: u32,
) -> Result<(i32, i32, Vec<u8>, String), String> {
    let mesh = load_mesh(path, format)?;
    let pixels = render_mesh(&mesh, width, height)?;
    let caption = format!(
        "3D · {} · {} vertices · {} triangles",
        format.label(),
        mesh.vertex_count(),
        mesh.triangle_count()
    );
    Ok((width as i32, height as i32, pixels, caption))
}

// ---------------------------------------------------------------------------
// OBJ
// ---------------------------------------------------------------------------

pub fn parse_obj(text: &str) -> Result<Mesh, String> {
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    for (line_index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("v") => {
                let mut values = [0.0f32; 3];
                for value in values.iter_mut() {
                    let token = parts.next().ok_or_else(|| {
                        format!(
                            "OBJ vertex on line {} has too few coordinates",
                            line_index + 1
                        )
                    })?;
                    *value = token.parse::<f32>().map_err(|_| {
                        format!("Invalid OBJ coordinate on line {}", line_index + 1)
                    })?;
                }
                if vertices.len() >= MAX_VERTICES {
                    return Err(format!(
                        "Model is too complex for the preview (more than {MAX_VERTICES} vertices)"
                    ));
                }
                vertices.push(values);
            }
            Some("f") => {
                let mut polygon: Vec<u32> = Vec::new();
                for token in parts {
                    let Some(first) = token.split('/').next() else {
                        continue;
                    };
                    let raw_index = first.parse::<i32>().map_err(|_| {
                        format!("Invalid OBJ face index on line {}", line_index + 1)
                    })?;
                    if raw_index == 0 {
                        return Err(format!(
                            "OBJ face index 0 is invalid on line {}",
                            line_index + 1
                        ));
                    }
                    let resolved: i64 = if raw_index > 0 {
                        raw_index as i64 - 1
                    } else {
                        vertices.len() as i64 + raw_index as i64
                    };
                    if resolved < 0 || resolved as usize >= vertices.len() {
                        return Err(format!(
                            "OBJ face references a missing vertex on line {}",
                            line_index + 1
                        ));
                    }
                    polygon.push(resolved as u32);
                    if polygon.len() > 4096 {
                        return Err(format!(
                            "OBJ face on line {} has too many vertices",
                            line_index + 1
                        ));
                    }
                }
                if polygon.len() >= 3 {
                    for i in 1..polygon.len() - 1 {
                        if triangles.len() >= MAX_TRIANGLES {
                            return Err(format!(
                                "Model is too complex for the preview (more than {MAX_TRIANGLES} triangles)"
                            ));
                        }
                        triangles.push([polygon[0], polygon[i], polygon[i + 1]]);
                    }
                }
            }
            _ => {}
        }
    }
    Mesh::new(vertices, triangles)
}

// ---------------------------------------------------------------------------
// GLB (glTF 2.0 binary)
// ---------------------------------------------------------------------------

type Mat4 = [f32; 16];

fn mat_identity() -> Mat4 {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0f32;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    out
}

fn transform_point(matrix: &Mat4, point: [f32; 3]) -> [f32; 3] {
    [
        matrix[0] * point[0] + matrix[4] * point[1] + matrix[8] * point[2] + matrix[12],
        matrix[1] * point[0] + matrix[5] * point[1] + matrix[9] * point[2] + matrix[13],
        matrix[2] * point[0] + matrix[6] * point[1] + matrix[10] * point[2] + matrix[14],
    ]
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_f32(data: &[u8], offset: usize) -> Option<f32> {
    data.get(offset..offset + 4)
        .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn glb_accessor(gltf: &serde_json::Value, index: usize) -> Result<&serde_json::Value, String> {
    gltf.get("accessors")
        .and_then(|accessors| accessors.get(index))
        .ok_or_else(|| format!("glTF accessor {index} is missing"))
}

fn glb_view_bounds(gltf: &serde_json::Value, view_index: usize) -> Result<(usize, usize), String> {
    let view = gltf
        .get("bufferViews")
        .and_then(|views| views.get(view_index))
        .ok_or_else(|| format!("glTF bufferView {view_index} is missing"))?;
    let buffer = view.get("buffer").and_then(|v| v.as_u64()).unwrap_or(0);
    if buffer != 0 {
        return Err("GLB uses an unsupported external buffer".to_string());
    }
    let offset = view.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let length =
        view.get("byteLength")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "glTF bufferView is missing byteLength".to_string())? as usize;
    Ok((offset, length))
}

fn glb_read_vec3(
    gltf: &serde_json::Value,
    bin: &[u8],
    accessor_index: usize,
) -> Result<Vec<[f32; 3]>, String> {
    let accessor = glb_accessor(gltf, accessor_index)?;
    if accessor.get("componentType").and_then(|v| v.as_u64()) != Some(5126) {
        return Err("Only FLOAT vertex positions are supported in GLB previews".to_string());
    }
    if accessor.get("type").and_then(|v| v.as_str()) != Some("VEC3") {
        return Err("Only VEC3 vertex positions are supported in GLB previews".to_string());
    }
    let count = accessor
        .get("count")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "glTF accessor is missing count".to_string())? as usize;
    if count > MAX_VERTICES {
        return Err(format!(
            "Model is too complex for the preview (more than {MAX_VERTICES} vertices)"
        ));
    }
    let view_index = accessor
        .get("bufferView")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "glTF vertex accessor has no bufferView".to_string())?
        as usize;
    let (view_offset, view_length) = glb_view_bounds(gltf, view_index)?;
    let accessor_offset = accessor
        .get("byteOffset")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let stride = gltf
        .get("bufferViews")
        .and_then(|views| views.get(view_index))
        .and_then(|view| view.get("byteStride"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(12);
    if stride < 12 {
        return Err("Invalid vertex stride".to_string());
    }
    let needed = accessor_offset
        .checked_add(count.saturating_mul(stride))
        .ok_or_else(|| "glTF accessor overflow".to_string())?;
    if needed > view_length {
        return Err("glTF vertex data is out of range".to_string());
    }
    let start = view_offset
        .checked_add(accessor_offset)
        .ok_or_else(|| "glTF buffer offset overflow".to_string())?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = start + i * stride;
        let x = read_f32(bin, base).ok_or_else(|| "Truncated glTF vertex data".to_string())?;
        let y = read_f32(bin, base + 4).ok_or_else(|| "Truncated glTF vertex data".to_string())?;
        let z = read_f32(bin, base + 8).ok_or_else(|| "Truncated glTF vertex data".to_string())?;
        out.push([x, y, z]);
    }
    Ok(out)
}

fn glb_read_indices(
    gltf: &serde_json::Value,
    bin: &[u8],
    accessor_index: usize,
) -> Result<Vec<u32>, String> {
    let accessor = glb_accessor(gltf, accessor_index)?;
    let component = accessor
        .get("componentType")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let size = match component {
        5121 => 1usize,
        5123 => 2,
        5125 => 4,
        other => return Err(format!("Unsupported glTF index component type {other}")),
    };
    if accessor.get("type").and_then(|v| v.as_str()) != Some("SCALAR") {
        return Err("glTF index accessor must be SCALAR".to_string());
    }
    let count = accessor
        .get("count")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "glTF index accessor is missing count".to_string())?
        as usize;
    if count > MAX_TRIANGLES * 3 {
        return Err(format!(
            "Model is too complex for the preview (more than {MAX_TRIANGLES} triangles)"
        ));
    }
    let view_index = accessor
        .get("bufferView")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "glTF index accessor has no bufferView".to_string())?
        as usize;
    let (view_offset, view_length) = glb_view_bounds(gltf, view_index)?;
    let accessor_offset = accessor
        .get("byteOffset")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let needed = accessor_offset
        .checked_add(count.saturating_mul(size))
        .ok_or_else(|| "glTF index accessor overflow".to_string())?;
    if needed > view_length {
        return Err("glTF index data is out of range".to_string());
    }
    let start = view_offset + accessor_offset;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = start + i * size;
        let value = match size {
            1 => *bin
                .get(base)
                .ok_or_else(|| "Truncated glTF index data".to_string())? as u32,
            2 => {
                let bytes = bin
                    .get(base..base + 2)
                    .ok_or_else(|| "Truncated glTF index data".to_string())?;
                u16::from_le_bytes([bytes[0], bytes[1]]) as u32
            }
            _ => read_u32(bin, base).ok_or_else(|| "Truncated glTF index data".to_string())?,
        };
        out.push(value);
    }
    Ok(out)
}

fn glb_node_matrix(node: &serde_json::Value) -> Result<Mat4, String> {
    if let Some(matrix) = node.get("matrix").and_then(|v| v.as_array())
        && matrix.len() == 16
    {
        let mut out = [0.0f32; 16];
        for (i, value) in matrix.iter().enumerate() {
            out[i] = value
                .as_f64()
                .ok_or_else(|| "Invalid node matrix".to_string())? as f32;
        }
        return Ok(out);
    }
    let mut translation = [0.0f32; 3];
    if let Some(t) = node.get("translation").and_then(|v| v.as_array())
        && t.len() == 3
    {
        for i in 0..3 {
            translation[i] = t[i].as_f64().unwrap_or(0.0) as f32;
        }
    }
    let mut rotation = [0.0f32, 0.0, 0.0, 1.0];
    if let Some(r) = node.get("rotation").and_then(|v| v.as_array())
        && r.len() == 4
    {
        for i in 0..4 {
            rotation[i] = r[i].as_f64().unwrap_or(if i == 3 { 1.0 } else { 0.0 }) as f32;
        }
    }
    let mut scale = [1.0f32; 3];
    if let Some(s) = node.get("scale").and_then(|v| v.as_array())
        && s.len() == 3
    {
        for i in 0..3 {
            scale[i] = s[i].as_f64().unwrap_or(1.0) as f32;
        }
    }
    let [x, y, z, w] = rotation;
    let r00 = 1.0 - 2.0 * (y * y + z * z);
    let r10 = 2.0 * (x * y + z * w);
    let r20 = 2.0 * (x * z - y * w);
    let r01 = 2.0 * (x * y - z * w);
    let r11 = 1.0 - 2.0 * (x * x + z * z);
    let r21 = 2.0 * (y * z + x * w);
    let r02 = 2.0 * (x * z + y * w);
    let r12 = 2.0 * (y * z - x * w);
    let r22 = 1.0 - 2.0 * (x * x + y * y);
    Ok([
        r00 * scale[0],
        r10 * scale[0],
        r20 * scale[0],
        0.0,
        r01 * scale[1],
        r11 * scale[1],
        r21 * scale[1],
        0.0,
        r02 * scale[2],
        r12 * scale[2],
        r22 * scale[2],
        0.0,
        translation[0],
        translation[1],
        translation[2],
        1.0,
    ])
}

fn glb_append_mesh(
    gltf: &serde_json::Value,
    bin: &[u8],
    mesh_index: usize,
    world: &Mat4,
    vertices: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<[u32; 3]>,
) -> Result<(), String> {
    let mesh = gltf
        .get("meshes")
        .and_then(|meshes| meshes.get(mesh_index))
        .ok_or_else(|| format!("glTF mesh {mesh_index} is missing"))?;
    let primitives = mesh
        .get("primitives")
        .and_then(|value| value.as_array())
        .ok_or_else(|| "glTF mesh has no primitives".to_string())?;
    for primitive in primitives {
        if let Some(mode) = primitive.get("mode").and_then(|v| v.as_u64())
            && mode != 4
        {
            continue;
        }
        let position_accessor = primitive
            .get("attributes")
            .and_then(|attrs| attrs.get("POSITION"))
            .and_then(|v| v.as_u64())
            .ok_or_else(|| {
                "glTF primitive has no uncompressed POSITION (Draco-compressed meshes are not supported)"
                    .to_string()
            })? as usize;
        let positions = glb_read_vec3(gltf, bin, position_accessor)?;
        if vertices.len() + positions.len() > MAX_VERTICES {
            return Err(format!(
                "Model is too complex for the preview (more than {MAX_VERTICES} vertices)"
            ));
        }
        let base = vertices.len() as u32;
        let local_vertex_count = positions.len() as u32;
        for position in positions {
            vertices.push(transform_point(world, position));
        }
        let indices: Vec<u32> = match primitive.get("indices").and_then(|v| v.as_u64()) {
            Some(index_accessor) => glb_read_indices(gltf, bin, index_accessor as usize)?,
            None => (0..local_vertex_count).collect(),
        };
        if !indices.len().is_multiple_of(3) {
            return Err("glTF triangle index list is not a multiple of 3".to_string());
        }
        for chunk in indices.as_chunks::<3>().0 {
            for index in chunk {
                if *index >= local_vertex_count {
                    return Err("glTF triangle references a missing vertex".to_string());
                }
            }
            if triangles.len() >= MAX_TRIANGLES {
                return Err(format!(
                    "Model is too complex for the preview (more than {MAX_TRIANGLES} triangles)"
                ));
            }
            triangles.push([base + chunk[0], base + chunk[1], base + chunk[2]]);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn glb_visit_node(
    gltf: &serde_json::Value,
    bin: &[u8],
    node_index: usize,
    parent: &Mat4,
    vertices: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<[u32; 3]>,
    depth: usize,
) -> Result<(), String> {
    if depth > 128 {
        return Err("glTF node hierarchy is too deep".to_string());
    }
    let node = gltf
        .get("nodes")
        .and_then(|nodes| nodes.get(node_index))
        .ok_or_else(|| format!("glTF node {node_index} is missing"))?;
    let world = mat_mul(parent, &glb_node_matrix(node)?);
    if let Some(mesh_index) = node.get("mesh").and_then(|v| v.as_u64()) {
        glb_append_mesh(gltf, bin, mesh_index as usize, &world, vertices, triangles)?;
    }
    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for child in children {
            if let Some(index) = child.as_u64() {
                glb_visit_node(
                    gltf,
                    bin,
                    index as usize,
                    &world,
                    vertices,
                    triangles,
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

pub fn parse_glb(data: &[u8]) -> Result<Mesh, String> {
    if data.len() < 20 || &data[0..4] != b"glTF" {
        return Err("Not a binary glTF (GLB) file".to_string());
    }
    let version = read_u32(data, 4).unwrap_or(0);
    if version != 2 {
        return Err(format!("Unsupported GLB version {version}"));
    }
    let total = read_u32(data, 8).unwrap_or(0) as usize;
    if total < 20 || total > data.len() {
        return Err("Truncated GLB file".to_string());
    }
    let mut offset = 12usize;
    let mut json: Option<serde_json::Value> = None;
    let mut bin: &[u8] = &[];
    while offset + 8 <= total {
        let length = read_u32(data, offset).unwrap_or(0) as usize;
        let kind = read_u32(data, offset + 4).unwrap_or(0);
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .filter(|end| *end <= total)
            .ok_or_else(|| "Truncated GLB chunk".to_string())?;
        match kind {
            0x4E4F534A => {
                json = Some(
                    serde_json::from_slice(&data[start..end])
                        .map_err(|err| format!("Invalid glTF JSON: {err}"))?,
                );
            }
            0x004E4942 => bin = &data[start..end],
            _ => {}
        }
        offset = end;
    }
    let gltf = json.ok_or_else(|| "GLB has no JSON chunk".to_string())?;
    if let Some(buffer) = gltf
        .get("buffers")
        .and_then(|v| v.as_array())
        .and_then(|buffers| buffers.first())
        && buffer.get("uri").is_some()
    {
        return Err("GLB with external buffers is not supported".to_string());
    }
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let identity = mat_identity();
    let mut visited_roots: Vec<usize> = Vec::new();
    if let Some(scene_nodes) = gltf
        .get("scenes")
        .and_then(|scenes| scenes.get(0))
        .and_then(|scene| scene.get("nodes"))
        .and_then(|nodes| nodes.as_array())
    {
        for node in scene_nodes {
            if let Some(index) = node.as_u64() {
                visited_roots.push(index as usize);
            }
        }
    }
    if visited_roots.is_empty() {
        // No scene node list: treat every node as a root.
        if let Some(nodes) = gltf.get("nodes").and_then(|v| v.as_array()) {
            visited_roots.extend(0..nodes.len());
        }
    }
    for root in visited_roots {
        glb_visit_node(
            &gltf,
            bin,
            root,
            &identity,
            &mut vertices,
            &mut triangles,
            0,
        )?;
    }
    if vertices.is_empty() {
        // A glTF with meshes but no nodes at all: read mesh 0 untransformed.
        if gltf
            .get("meshes")
            .and_then(|meshes| meshes.as_array())
            .map(|meshes| !meshes.is_empty())
            .unwrap_or(false)
        {
            glb_append_mesh(&gltf, bin, 0, &identity, &mut vertices, &mut triangles)?;
        }
    }
    Mesh::new(vertices, triangles)
}

// ---------------------------------------------------------------------------
// FBX (binary and ASCII)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum FbxProp {
    FloatArray(Vec<f32>),
    DoubleArray(Vec<f64>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
    Other,
}

struct FbxNode {
    name: String,
    end: usize,
    child_start: usize,
    props: Vec<FbxProp>,
}

fn fbx_take<'a>(
    data: &'a [u8],
    offset: &mut usize,
    count: usize,
    end: usize,
) -> Result<&'a [u8], String> {
    let start = *offset;
    let stop = start
        .checked_add(count)
        .ok_or_else(|| "FBX record offset overflow".to_string())?;
    if stop > end || stop > data.len() {
        return Err("Truncated FBX record".to_string());
    }
    *offset = stop;
    Ok(&data[start..stop])
}

fn fbx_u32(data: &[u8], offset: &mut usize, end: usize) -> Result<u32, String> {
    let bytes = fbx_take(data, offset, 4, end)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn fbx_u64(data: &[u8], offset: &mut usize, end: usize) -> Result<u64, String> {
    let bytes = fbx_take(data, offset, 8, end)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn fbx_parse_prop(data: &[u8], offset: &mut usize, end: usize) -> Result<FbxProp, String> {
    let type_bytes = fbx_take(data, offset, 1, end)?;
    let kind = type_bytes[0];
    match kind {
        b'Y' => {
            fbx_take(data, offset, 2, end)?;
            Ok(FbxProp::Other)
        }
        b'C' => {
            fbx_take(data, offset, 1, end)?;
            Ok(FbxProp::Other)
        }
        b'I' => {
            fbx_take(data, offset, 4, end)?;
            Ok(FbxProp::Other)
        }
        b'F' => {
            fbx_take(data, offset, 4, end)?;
            Ok(FbxProp::Other)
        }
        b'D' => {
            fbx_take(data, offset, 8, end)?;
            Ok(FbxProp::Other)
        }
        b'L' => {
            fbx_take(data, offset, 8, end)?;
            Ok(FbxProp::Other)
        }
        b'S' | b'R' => {
            let length = fbx_u32(data, offset, end)? as usize;
            fbx_take(data, offset, length, end)?;
            Ok(FbxProp::Other)
        }
        b'f' | b'd' | b'i' | b'l' | b'b' => {
            let count = fbx_u32(data, offset, end)? as usize;
            let encoding = fbx_u32(data, offset, end)?;
            let compressed_len = fbx_u32(data, offset, end)? as usize;
            let raw = fbx_take(data, offset, compressed_len, end)?;
            let element_size = match kind {
                b'f' | b'i' => 4usize,
                b'd' | b'l' => 8,
                _ => 1,
            };
            let expected = count
                .checked_mul(element_size)
                .ok_or_else(|| "FBX array is too large".to_string())?;
            if expected > 64 * 1024 * 1024 {
                return Err("FBX array is too large for the preview".to_string());
            }
            let decoded_owned;
            let bytes: &[u8] = if encoding == 0 {
                if raw.len() < expected {
                    return Err("Truncated FBX array".to_string());
                }
                &raw[..expected]
            } else if encoding == 1 {
                let mut out = Vec::with_capacity(expected.min(64 * 1024 * 1024));
                ZlibDecoder::new(raw)
                    .take(expected as u64 + 1)
                    .read_to_end(&mut out)
                    .map_err(|err| format!("Corrupt compressed FBX array: {err}"))?;
                if out.len() < expected {
                    return Err("Truncated compressed FBX array".to_string());
                }
                out.truncate(expected);
                decoded_owned = out;
                &decoded_owned
            } else {
                return Err(format!("Unsupported FBX array encoding {encoding}"));
            };
            Ok(match kind {
                b'f' => FbxProp::FloatArray(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| f32::from_le_bytes(*c))
                        .collect(),
                ),
                b'd' => FbxProp::DoubleArray(
                    bytes
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|c| f64::from_le_bytes(*c))
                        .collect(),
                ),
                b'i' => FbxProp::IntArray(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| i32::from_le_bytes(*c))
                        .collect(),
                ),
                b'l' => FbxProp::LongArray(
                    bytes
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|c| i64::from_le_bytes(*c))
                        .collect(),
                ),
                _ => FbxProp::Other,
            })
        }
        other => Err(format!("Unsupported FBX property type '{}'", other as char)),
    }
}

fn fbx_read_node(data: &[u8], offset: usize, wide: bool) -> Result<Option<FbxNode>, String> {
    let header_size = if wide { 25 } else { 13 };
    if offset + header_size > data.len() {
        return Ok(None);
    }
    if data[offset..offset + header_size].iter().all(|b| *b == 0) {
        return Ok(None);
    }
    let mut off = offset;
    let end = if wide {
        fbx_u64(data, &mut off, data.len())? as usize
    } else {
        fbx_u32(data, &mut off, data.len())? as usize
    };
    let num_props = if wide {
        fbx_u64(data, &mut off, data.len())?
    } else {
        fbx_u32(data, &mut off, data.len())? as u64
    };
    let prop_len = if wide {
        fbx_u64(data, &mut off, data.len())? as usize
    } else {
        fbx_u32(data, &mut off, data.len())? as usize
    };
    let name_len = *fbx_take(data, &mut off, 1, data.len())?
        .first()
        .unwrap_or(&0) as usize;
    if end <= offset || end > data.len() {
        return Err("Truncated FBX node".to_string());
    }
    let name_bytes = fbx_take(data, &mut off, name_len, end)?;
    let name = String::from_utf8_lossy(name_bytes).into_owned();
    let props_end = off
        .checked_add(prop_len)
        .filter(|props_end| *props_end <= end)
        .ok_or_else(|| "Invalid FBX property list".to_string())?;
    let mut props = Vec::new();
    for _ in 0..num_props {
        if off >= props_end {
            break;
        }
        props.push(fbx_parse_prop(data, &mut off, props_end)?);
    }
    off = props_end;
    Ok(Some(FbxNode {
        name,
        end,
        child_start: off,
        props,
    }))
}

fn fbx_prop_floats(props: &[FbxProp]) -> Option<Vec<f64>> {
    match props.first()? {
        FbxProp::FloatArray(values) => Some(values.iter().map(|v| *v as f64).collect()),
        FbxProp::DoubleArray(values) => Some(values.clone()),
        _ => None,
    }
}

fn fbx_prop_ints(props: &[FbxProp]) -> Option<Vec<i64>> {
    match props.first()? {
        FbxProp::IntArray(values) => Some(values.iter().map(|v| *v as i64).collect()),
        FbxProp::LongArray(values) => Some(values.clone()),
        _ => None,
    }
}

fn append_fbx_geometry(
    raw_vertices: &[f64],
    polygons: &[i64],
    vertices: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<[u32; 3]>,
) -> Result<(), String> {
    if !raw_vertices.len().is_multiple_of(3) {
        return Err("FBX vertex array length is not a multiple of 3".to_string());
    }
    let count = raw_vertices.len() / 3;
    if count == 0 {
        return Ok(());
    }
    if vertices.len() + count > MAX_VERTICES {
        return Err(format!(
            "Model is too complex for the preview (more than {MAX_VERTICES} vertices)"
        ));
    }
    let base = vertices.len() as i64;
    for chunk in raw_vertices.as_chunks::<3>().0 {
        vertices.push([chunk[0] as f32, chunk[1] as f32, chunk[2] as f32]);
    }
    let total_vertices = vertices.len() as i64;
    let mut polygon: Vec<u32> = Vec::new();
    let flush = |polygon: &mut Vec<u32>, triangles: &mut Vec<[u32; 3]>| -> Result<(), String> {
        if polygon.len() >= 3 {
            for i in 1..polygon.len() - 1 {
                if triangles.len() >= MAX_TRIANGLES {
                    return Err(format!(
                        "Model is too complex for the preview (more than {MAX_TRIANGLES} triangles)"
                    ));
                }
                triangles.push([polygon[0], polygon[i], polygon[i + 1]]);
            }
        }
        polygon.clear();
        Ok(())
    };
    for raw in polygons {
        let index = if *raw < 0 { -*raw - 1 } else { *raw };
        if index < 0 || index + base >= total_vertices || index >= count as i64 {
            return Err("FBX polygon references a missing vertex".to_string());
        }
        polygon.push((index + base) as u32);
        if *raw < 0 {
            flush(&mut polygon, triangles)?;
        }
        if polygon.len() > 8192 {
            return Err("FBX polygon has too many vertices".to_string());
        }
    }
    if !polygon.is_empty() {
        return Err("FBX polygon list is not terminated".to_string());
    }
    Ok(())
}

fn fbx_scan_nodes(
    data: &[u8],
    start: usize,
    limit: usize,
    wide: bool,
    vertices: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<[u32; 3]>,
    depth: usize,
) -> Result<(), String> {
    if depth > 64 {
        return Err("FBX node tree is too deep".to_string());
    }
    let mut offset = start;
    while offset < limit {
        let Some(node) = fbx_read_node(data, offset, wide)? else {
            break;
        };
        if node.end <= offset || node.end > limit {
            return Err("Invalid FBX node bounds".to_string());
        }
        if node.name == "Geometry" {
            let mut raw_vertices: Option<Vec<f64>> = None;
            let mut polygons: Option<Vec<i64>> = None;
            let mut child_offset = node.child_start;
            while child_offset < node.end {
                let Some(child) = fbx_read_node(data, child_offset, wide)? else {
                    break;
                };
                if child.end <= child_offset || child.end > node.end {
                    return Err("Invalid FBX child node bounds".to_string());
                }
                match child.name.as_str() {
                    "Vertices" => raw_vertices = fbx_prop_floats(&child.props),
                    "PolygonVertexIndex" => polygons = fbx_prop_ints(&child.props),
                    _ => {}
                }
                child_offset = child.end;
            }
            if let (Some(raw), Some(polys)) = (raw_vertices, polygons) {
                append_fbx_geometry(&raw, &polys, vertices, triangles)?;
            }
        }
        if node.child_start < node.end {
            fbx_scan_nodes(
                data,
                node.child_start,
                node.end,
                wide,
                vertices,
                triangles,
                depth + 1,
            )?;
        }
        offset = node.end;
    }
    Ok(())
}

fn parse_fbx_ascii_arrays(text: &str, keyword: &str) -> Vec<Vec<f64>> {
    let mut results = Vec::new();
    let mut search_from = 0usize;
    while let Some(relative) = text[search_from..].find(keyword) {
        let position = search_from + relative;
        let after_keyword = &text[position + keyword.len()..];
        let Some(brace) = after_keyword.find('{') else {
            break;
        };
        let after_brace = &after_keyword[brace..];
        let Some(close) = after_brace.find('}') else {
            break;
        };
        let block = &after_brace[..close];
        let Some(a_pos) = block.find("a:") else {
            search_from = position + keyword.len();
            continue;
        };
        let values: Vec<f64> = block[a_pos + 2..]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|token| !token.is_empty())
            .filter_map(|token| token.parse::<f64>().ok())
            .collect();
        results.push(values);
        search_from = position + keyword.len() + brace + close + 1;
    }
    results
}

pub fn parse_fbx_ascii(text: &str) -> Result<Mesh, String> {
    let vertices_arrays = parse_fbx_ascii_arrays(text, "Vertices:");
    let polygon_arrays = parse_fbx_ascii_arrays(text, "PolygonVertexIndex:");
    if vertices_arrays.is_empty() || polygon_arrays.is_empty() {
        return Err("ASCII FBX has no geometry".to_string());
    }
    if vertices_arrays.len() != polygon_arrays.len() {
        return Err("ASCII FBX geometry blocks do not pair up".to_string());
    }
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    for (raw_vertices, raw_polygons) in vertices_arrays.iter().zip(polygon_arrays.iter()) {
        let polygons: Vec<i64> = raw_polygons.iter().map(|v| *v as i64).collect();
        append_fbx_geometry(raw_vertices, &polygons, &mut vertices, &mut triangles)?;
    }
    Mesh::new(vertices, triangles)
}

pub fn parse_fbx(data: &[u8]) -> Result<Mesh, String> {
    if data.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00") {
        if data.len() < 27 {
            return Err("Truncated FBX header".to_string());
        }
        let version = read_u32(data, 23).ok_or_else(|| "Truncated FBX version".to_string())?;
        let wide = version >= 7500;
        let mut vertices: Vec<[f32; 3]> = Vec::new();
        let mut triangles: Vec<[u32; 3]> = Vec::new();
        let offset = 27usize;
        fbx_scan_nodes(
            data,
            offset,
            data.len(),
            wide,
            &mut vertices,
            &mut triangles,
            0,
        )?;
        return Mesh::new(vertices, triangles);
    }
    let text = String::from_utf8_lossy(data);
    if text.contains("Vertices:") && text.contains("PolygonVertexIndex:") {
        return parse_fbx_ascii(&text);
    }
    Err("Unsupported or corrupt FBX file (no binary or ASCII geometry found)".to_string())
}

// ---------------------------------------------------------------------------
// Software rasterizer
// ---------------------------------------------------------------------------

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = dot(v, v).sqrt();
    if length < 1e-8 {
        [0.0, 0.0, 1.0]
    } else {
        [v[0] / length, v[1] / length, v[2] / length]
    }
}

/// Render a flat-shaded, z-buffered isometric thumbnail as tightly packed RGBA
/// bytes (width * height * 4, opaque alpha).
pub fn render_mesh(mesh: &Mesh, width: u32, height: u32) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err("Invalid thumbnail size".to_string());
    }
    if mesh.vertices.is_empty() || mesh.triangles.is_empty() {
        return Err("No 3D geometry found".to_string());
    }
    // Camera basis: z points toward the viewer (isometric-ish three-quarter view).
    let view = normalize([1.0, -1.15, 0.85]);
    let right = normalize(cross([0.0, 0.0, 1.0], view));
    let up = normalize(cross(view, right));
    let cam: Vec<[f32; 3]> = mesh
        .vertices
        .iter()
        .map(|vertex| [dot(*vertex, right), dot(*vertex, up), dot(*vertex, view)])
        .collect();
    let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for point in &cam {
        min_x = min_x.min(point[0]);
        max_x = max_x.max(point[0]);
        min_y = min_y.min(point[1]);
        max_y = max_y.max(point[1]);
    }
    let span_x = (max_x - min_x).max(1e-5);
    let span_y = (max_y - min_y).max(1e-5);
    let w = width as f32;
    let h = height as f32;
    let scale = ((w * 0.86) / span_x).min((h * 0.86) / span_y);
    let center_x = (min_x + max_x) * 0.5;
    let center_y = (min_y + max_y) * 0.5;
    let project = |point: &[f32; 3]| -> [f32; 3] {
        [
            (point[0] - center_x) * scale + w * 0.5,
            -(point[1] - center_y) * scale + h * 0.5,
            point[2],
        ]
    };
    let light = normalize([0.35, 0.55, 0.78]);
    let background = [26u8, 29, 36, 255];
    let base = [0.42f32, 0.62, 0.86];
    let pixel_count = (width as usize) * (height as usize);
    let mut buffer = Vec::with_capacity(pixel_count * 4);
    for _ in 0..pixel_count {
        buffer.extend_from_slice(&background);
    }
    let mut zbuffer = vec![f32::NEG_INFINITY; pixel_count];

    for triangle in &mesh.triangles {
        let p0 = cam[triangle[0] as usize];
        let p1 = cam[triangle[1] as usize];
        let p2 = cam[triangle[2] as usize];
        let mut normal = normalize(cross(
            [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]],
            [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]],
        ));
        if normal[2] < 0.0 {
            normal = [-normal[0], -normal[1], -normal[2]];
        }
        let shade = 0.30 + 0.70 * dot(normal, light).max(0.0);
        let q0 = project(&p0);
        let q1 = project(&p1);
        let q2 = project(&p2);
        let edge = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| -> f32 {
            (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
        };
        let area = edge(q0, q1, q2);
        if area.abs() < 1e-6 {
            continue;
        }
        let min_px = q0[0].min(q1[0]).min(q2[0]).floor().max(0.0) as i32;
        let max_px = q0[0].max(q1[0]).max(q2[0]).ceil().min(w - 1.0) as i32;
        let min_py = q0[1].min(q1[1]).min(q2[1]).floor().max(0.0) as i32;
        let max_py = q0[1].max(q1[1]).max(q2[1]).ceil().min(h - 1.0) as i32;
        if min_px > max_px || min_py > max_py {
            continue;
        }
        let r = (base[0] * shade).clamp(0.0, 1.0);
        let g = (base[1] * shade).clamp(0.0, 1.0);
        let b = (base[2] * shade).clamp(0.0, 1.0);
        let color = [
            (r * 255.0).round() as u8,
            (g * 255.0).round() as u8,
            (b * 255.0).round() as u8,
            255,
        ];
        for y in min_py..=max_py {
            for x in min_px..=max_px {
                let sample = [x as f32 + 0.5, y as f32 + 0.5, 0.0];
                let w0 = edge(q1, q2, sample) / area;
                let w1 = edge(q2, q0, sample) / area;
                let w2 = edge(q0, q1, sample) / area;
                if w0 >= -0.0001 && w1 >= -0.0001 && w2 >= -0.0001 {
                    let depth = w0 * q0[2] + w1 * q1[2] + w2 * q2[2];
                    let index = (y as usize) * (width as usize) + x as usize;
                    if depth > zbuffer[index] {
                        zbuffer[index] = depth;
                        let offset = index * 4;
                        buffer[offset..offset + 4].copy_from_slice(&color);
                    }
                }
            }
        }
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_glb(json: &str, bin: &[u8]) -> Vec<u8> {
        let mut json_bytes = json.as_bytes().to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin_bytes = bin.to_vec();
        while !bin_bytes.len().is_multiple_of(4) {
            bin_bytes.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E4942u32.to_le_bytes());
        out.extend_from_slice(&bin_bytes);
        out
    }

    #[test]
    fn frames_are_recognised_by_extension() {
        assert_eq!(ModelFormat::from_extension("GLB"), Some(ModelFormat::Glb));
        assert_eq!(ModelFormat::from_extension(".obj"), Some(ModelFormat::Obj));
        assert_eq!(ModelFormat::from_extension("fbx"), Some(ModelFormat::Fbx));
        assert_eq!(ModelFormat::from_extension("png"), None);
        assert_eq!(
            ModelFormat::from_path(Path::new("/a/b/model.FBX")),
            Some(ModelFormat::Fbx)
        );
        assert_eq!(ModelFormat::Glb.label(), "GLB");
    }

    #[test]
    fn obj_parses_vertices_polygons_and_negative_indices() {
        let text = "# simple\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvn 0 0 1\nf 1/1/1 2/1/1 3/1/1 4/1/1\nv 2 2 0\nf -1 -2 -3\n";
        let mesh = parse_obj(text).unwrap();
        assert_eq!(mesh.vertex_count(), 5);
        assert_eq!(mesh.triangle_count(), 3); // quad split in 2 + last triangle
        assert_eq!(mesh.triangles[0], [0, 1, 2]);
        assert_eq!(mesh.triangles[1], [0, 2, 3]);

        assert!(parse_obj("v 0 0\n").is_err());
        assert!(
            parse_obj("v 0 0 0\nf 1 2 3\n")
                .unwrap_err()
                .contains("missing vertex")
        );
        assert!(parse_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 0 2\n").is_err());
        assert!(
            parse_obj("# only comments\n")
                .unwrap_err()
                .contains("No 3D geometry")
        );
    }

    #[test]
    fn glb_parses_indexed_mesh_with_node_translation() {
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let indices_offset = bin.len();
        for i in [0u16, 1, 2] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let json = format!(
            r#"{{
              "asset": {{"version": "2.0"}},
              "buffers": [{{"byteLength": {bin_len}}}],
              "bufferViews": [
                {{"buffer": 0, "byteOffset": 0, "byteLength": {pos_len}}},
                {{"buffer": 0, "byteOffset": {ind_off}, "byteLength": 6}}
              ],
              "accessors": [
                {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
                {{"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}}
              ],
              "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}, "indices": 1}}]}}],
              "nodes": [{{"mesh": 0, "translation": [10, 0, 0]}}],
              "scenes": [{{"nodes": [0]}}]
            }}"#,
            bin_len = bin.len(),
            pos_len = indices_offset,
            ind_off = indices_offset
        );
        let glb = minimal_glb(&json, &bin);
        let mesh = parse_glb(&glb).unwrap();
        assert_eq!(mesh.vertex_count(), 3);
        assert_eq!(mesh.triangle_count(), 1);
        assert_eq!(mesh.triangles[0], [0, 1, 2]);
        assert!((mesh.vertices[0][0] - 10.0).abs() < 1e-5);
        assert!((mesh.vertices[1][0] - 11.0).abs() < 1e-5);

        assert!(parse_glb(b"not glb").is_err());
        let no_geo = minimal_glb(
            r#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[]}]}"#,
            &[],
        );
        assert!(parse_glb(&no_geo).unwrap_err().contains("No 3D geometry"));
    }

    #[test]
    fn glb_supports_non_indexed_and_quaternion_rotation() {
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let json = format!(
            r#"{{
              "asset": {{"version": "2.0"}},
              "buffers": [{{"byteLength": {len}}}],
              "bufferViews": [{{"buffer": 0, "byteOffset": 0, "byteLength": {len}}}],
              "accessors": [{{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}}],
              "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}}}]}}],
              "nodes": [{{"mesh": 0, "rotation": [0, 0, 0.7071068, 0.7071068]}}]
            }}"#,
            len = bin.len()
        );
        let glb = minimal_glb(&json, &bin);
        let mesh = parse_glb(&glb).unwrap();
        assert_eq!(mesh.triangle_count(), 1);
        // 90-degree rotation around Z maps (1,0,0) to ~(0,1,0).
        assert!((mesh.vertices[1][0]).abs() < 1e-4);
        assert!((mesh.vertices[1][1] - 1.0).abs() < 1e-4);
    }

    fn fbx_prop_double_array(values: &[f64]) -> Vec<u8> {
        let mut out = vec![b'd'];
        out.extend_from_slice(&(values.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&((values.len() * 8) as u32).to_le_bytes());
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn fbx_prop_int_array(values: &[i32]) -> Vec<u8> {
        let mut out = vec![b'i'];
        out.extend_from_slice(&(values.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&((values.len() * 4) as u32).to_le_bytes());
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn fbx_node(
        base: usize,
        name: &str,
        props: &[u8],
        num_props: u32,
        children: &[u8],
        null_terminate: bool,
    ) -> (Vec<u8>, usize) {
        let child_start = base + 13 + name.len() + props.len();
        let end = child_start + children.len() + if null_terminate { 13 } else { 0 };
        let mut out = Vec::new();
        out.extend_from_slice(&(end as u32).to_le_bytes());
        out.extend_from_slice(&num_props.to_le_bytes());
        out.extend_from_slice(&(props.len() as u32).to_le_bytes());
        out.push(name.len() as u8);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(props);
        out.extend_from_slice(children);
        if null_terminate {
            out.extend_from_slice(&[0u8; 13]);
        }
        (out, end)
    }

    fn binary_fbx_fixture() -> Vec<u8> {
        // Build a tiny FBX 7400 file with a Geometry node containing a quad.
        let mut header = Vec::new();
        header.extend_from_slice(b"Kaydara FBX Binary  \x00\x1a\x00");
        header.extend_from_slice(&7400u32.to_le_bytes());
        let geom_base = header.len();
        let geom_child_start = geom_base + 13 + "Geometry".len();
        let verts_props =
            fbx_prop_double_array(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]);
        let (verts_node, verts_end) =
            fbx_node(geom_child_start, "Vertices", &verts_props, 1, &[], false);
        let poly_props = fbx_prop_int_array(&[0, 1, 2, -4]);
        let (poly_node, _) = fbx_node(verts_end, "PolygonVertexIndex", &poly_props, 1, &[], false);
        let mut children = Vec::new();
        children.extend_from_slice(&verts_node);
        children.extend_from_slice(&poly_node);
        let (geom_node, geom_end) = fbx_node(geom_base, "Geometry", &[], 0, &children, true);
        let mut data = header;
        data.extend_from_slice(&geom_node);
        data.extend_from_slice(&[0u8; 13]); // top-level sentinel
        assert_eq!(geom_end, data.len() - 13);
        data
    }

    #[test]
    fn fbx_binary_parses_geometry_inside_objects_node() {
        // Wrap the Geometry value in an Objects node to exercise recursion.
        let mut header = Vec::new();
        header.extend_from_slice(b"Kaydara FBX Binary  \x00\x1a\x00");
        header.extend_from_slice(&7400u32.to_le_bytes());
        let objects_base = header.len();
        let objects_child_start = objects_base + 13 + "Objects".len();
        let verts_props = fbx_prop_double_array(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        // Geometry starts at objects_child_start; recompute with absolute offsets.
        let geom_base = objects_child_start;
        let geom_child_start = geom_base + 13 + "Geometry".len();
        let (verts_node, verts_end) =
            fbx_node(geom_child_start, "Vertices", &verts_props, 1, &[], false);
        let poly_props = fbx_prop_int_array(&[0, 1, -3]);
        let (poly_node, poly_end) =
            fbx_node(verts_end, "PolygonVertexIndex", &poly_props, 1, &[], false);
        let mut geom_children = Vec::new();
        geom_children.extend_from_slice(&verts_node);
        geom_children.extend_from_slice(&poly_node);
        assert_eq!(poly_end, geom_child_start + geom_children.len());
        let (geom_node, geom_end) = fbx_node(geom_base, "Geometry", &[], 0, &geom_children, true);
        // Objects children include Geometry and its terminating null record (inside geom_node).
        let (objects_node, objects_end) =
            fbx_node(objects_base, "Objects", &[], 0, &geom_node, true);
        let mut data = header;
        data.extend_from_slice(&objects_node);
        data.extend_from_slice(&[0u8; 13]);
        assert_eq!(objects_end, data.len() - 13);
        let _ = geom_end;
        let mesh = parse_fbx(&data).unwrap();
        assert_eq!(mesh.vertex_count(), 3);
        assert_eq!(mesh.triangle_count(), 1);
        assert_eq!(mesh.triangles[0], [0, 1, 2]);

        // The flat fixture also parses (recursion stops at top-level Geometry).
        let flat = binary_fbx_fixture();
        let mesh = parse_fbx(&flat).unwrap();
        assert_eq!(mesh.vertex_count(), 4);
        assert_eq!(mesh.triangle_count(), 2);
    }

    fn fbx_node_wide(
        base: usize,
        name: &str,
        props: &[u8],
        num_props: u64,
        children: &[u8],
        null_terminate: bool,
    ) -> (Vec<u8>, usize) {
        let child_start = base + 25 + name.len() + props.len();
        let end = child_start + children.len() + if null_terminate { 25 } else { 0 };
        let mut out = Vec::new();
        out.extend_from_slice(&(end as u64).to_le_bytes());
        out.extend_from_slice(&num_props.to_le_bytes());
        out.extend_from_slice(&(props.len() as u64).to_le_bytes());
        out.push(name.len() as u8);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(props);
        out.extend_from_slice(children);
        if null_terminate {
            out.extend_from_slice(&[0u8; 25]);
        }
        (out, end)
    }

    #[test]
    fn fbx_binary_wide_offsets_parse() {
        // FBX 7500+ uses 64-bit offsets/lengths and 25-byte null records.
        let mut header = Vec::new();
        header.extend_from_slice(b"Kaydara FBX Binary  \x00\x1a\x00");
        header.extend_from_slice(&7500u32.to_le_bytes());
        let geom_base = header.len();
        let geom_child_start = geom_base + 25 + "Geometry".len();
        let verts_props = fbx_prop_double_array(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let (verts_node, verts_end) =
            fbx_node_wide(geom_child_start, "Vertices", &verts_props, 1, &[], false);
        let poly_props = fbx_prop_int_array(&[0, 1, -3]);
        let (poly_node, _) =
            fbx_node_wide(verts_end, "PolygonVertexIndex", &poly_props, 1, &[], false);
        let mut children = Vec::new();
        children.extend_from_slice(&verts_node);
        children.extend_from_slice(&poly_node);
        let (geom_node, geom_end) = fbx_node_wide(geom_base, "Geometry", &[], 0, &children, true);
        let mut data = header;
        data.extend_from_slice(&geom_node);
        data.extend_from_slice(&[0u8; 25]);
        assert_eq!(geom_end, data.len() - 25);
        let mesh = parse_fbx(&data).unwrap();
        assert_eq!(mesh.vertex_count(), 3);
        assert_eq!(mesh.triangle_count(), 1);
    }

    #[test]
    fn fbx_ascii_parses_geometry_and_triangulates() {
        let text = r#"; FBX 7.4.0 project file
Objects: {
 Geometry: 1, "Geometry::Quad", "Mesh" {
  Vertices: *12 {
   a: 0,0,0,1,0,0,1,1,0,0,1,0
  }
  PolygonVertexIndex: *4 {
   a: 0,1,2,-4
  }
 }
}
"#;
        let mesh = parse_fbx_ascii(text).unwrap();
        assert_eq!(mesh.vertex_count(), 4);
        assert_eq!(mesh.triangle_count(), 2);
        assert!(parse_fbx(text.as_bytes()).is_ok());
        assert!(parse_fbx(b"not an fbx").is_err());
    }

    #[test]
    fn fbx_binary_supports_compressed_arrays() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let values = [0.0f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let raw: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&raw).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut props = vec![b'd'];
        props.extend_from_slice(&(values.len() as u32).to_le_bytes());
        props.extend_from_slice(&1u32.to_le_bytes());
        props.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        props.extend_from_slice(&compressed);

        let mut header = Vec::new();
        header.extend_from_slice(b"Kaydara FBX Binary  \x00\x1a\x00");
        header.extend_from_slice(&7400u32.to_le_bytes());
        let geom_base = header.len();
        let geom_child_start = geom_base + 13 + "Geometry".len();
        let (verts_node, verts_end) = fbx_node(geom_child_start, "Vertices", &props, 1, &[], false);
        let poly_props = fbx_prop_int_array(&[0, 1, -3]);
        let (poly_node, _) = fbx_node(verts_end, "PolygonVertexIndex", &poly_props, 1, &[], false);
        let mut children = Vec::new();
        children.extend_from_slice(&verts_node);
        children.extend_from_slice(&poly_node);
        let (geom_node, _) = fbx_node(geom_base, "Geometry", &[], 0, &children, true);
        let mut data = header;
        data.extend_from_slice(&geom_node);
        data.extend_from_slice(&[0u8; 13]);
        let mesh = parse_fbx(&data).unwrap();
        assert_eq!(mesh.vertex_count(), 3);
        assert_eq!(mesh.triangle_count(), 1);
    }

    #[test]
    fn renderer_produces_rgba_with_geometry_pixels() {
        let mesh = parse_obj("v 0 0 0\nv 2 0 0\nv 0 2 0\nf 1 2 3\n").unwrap();
        let pixels = render_mesh(&mesh, 64, 48).unwrap();
        assert_eq!(pixels.len(), 64 * 48 * 4);
        let bg = [26u8, 29, 36, 255];
        let mut non_bg = 0usize;
        for chunk in pixels.as_chunks::<4>().0 {
            assert_eq!(chunk[3], 255);
            if chunk != &bg {
                non_bg += 1;
            }
        }
        assert!(non_bg > 50, "expected shaded triangle pixels, got {non_bg}");
        assert_eq!(
            render_mesh(&mesh, 64, 48).unwrap(),
            pixels,
            "deterministic output"
        );
        assert!(render_mesh(&mesh, 0, 48).is_err());
        let empty = Mesh {
            vertices: Vec::new(),
            triangles: Vec::new(),
        };
        assert!(render_mesh(&empty, 16, 16).is_err());
    }

    #[test]
    fn render_preview_reports_caption() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("triangle.obj");
        fs::write(
            &path,
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\nf 1 2 4\n",
        )
        .unwrap();
        let (w, h, pixels, caption) = render_preview(&path, ModelFormat::Obj, 64, 48).unwrap();
        assert_eq!((w, h), (64, 48));
        assert_eq!(pixels.len(), 64 * 48 * 4);
        assert_eq!(caption, "3D · OBJ · 4 vertices · 2 triangles");
    }
}
