//! Parse in a resource-limited child. Only packed finite triangle positions
//! cross the process boundary. No materials, scripts or external textures.
use super::*;
use base64::Engine;
use glam::Mat4;
use std::{
    io::{Read, Write},
    path::Path,
};

const MAX_FACES: usize = 800_000;
const MAX_BYTES: usize = 80 << 20;
pub type Triangle = [Vec3; 3];
pub struct Mesh(pub Vec<Triangle>);

fn read(path: &Path) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
fn gltf(bytes: &[u8], path: &Path) -> Option<Vec<Triangle>> {
    let asset = gltf::Gltf::from_slice(bytes).ok()?;
    let mut buffers = vec![];
    let mut budget = MAX_BYTES;
    for buffer in asset.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => asset.blob.clone()?,
            gltf::buffer::Source::Uri(uri) if uri.starts_with("data:") => {
                base64::engine::general_purpose::STANDARD
                    .decode(uri.split_once(";base64,")?.1)
                    .ok()?
            }
            gltf::buffer::Source::Uri(uri) => {
                // Local binary sidecars only, with no traversal or symlinks.
                if uri.contains('/') || !uri.ends_with(".bin") {
                    return None;
                }
                let p = path.with_file_name(uri);
                if p.is_symlink() {
                    return None;
                }
                read(&p)?
            }
        };
        budget = budget.checked_sub(data.len())?;
        buffers.push(data);
    }
    let scene = asset.default_scene().or_else(|| asset.scenes().next())?;
    let mut stack: Vec<_> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    let mut visited = HashSet::new();
    let mut triangles = vec![];
    while let Some((node, parent)) = stack.pop() {
        if !visited.insert(node.index()) {
            continue;
        }
        let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        stack.extend(node.children().map(|n| (n, world)));
        let Some(mesh) = node.mesh() else { continue };
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|b| buffers.get(b.index()).map(Vec::as_slice));
            let points: Vec<_> = reader
                .read_positions()?
                .take(3 * MAX_FACES)
                .map(|v| world.transform_point3(Vec3::from(v)))
                .collect();
            let ids: Vec<u32> = match reader.read_indices() {
                Some(indices) => indices.into_u32().take(3 * MAX_FACES).collect(),
                None => (0..points.len() as u32).collect(),
            };
            for face in ids.chunks_exact(3) {
                triangles.push([
                    *points.get(face[0] as usize)?,
                    *points.get(face[1] as usize)?,
                    *points.get(face[2] as usize)?,
                ]);
                if triangles.len() > MAX_FACES {
                    return None;
                }
            }
        }
    }
    Some(triangles)
}
fn three_mf(path: &Path) -> Option<Vec<Triangle>> {
    let data = media::extract(path, "3D/3dmodel.model", MAX_BYTES)?;
    let doc = roxmltree::Document::parse(std::str::from_utf8(&data).ok()?).ok()?;
    let mut faces = vec![];
    for mesh in doc.descendants().filter(|n| n.tag_name().name() == "mesh") {
        let mut verts = vec![];
        for node in mesh.descendants() {
            let attr = |k: &str| node.attribute(k);
            match node.tag_name().name() {
                "vertex" => verts.push(Vec3::new(
                    attr("x")?.parse().ok()?,
                    attr("y")?.parse().ok()?,
                    attr("z")?.parse().ok()?,
                )),
                "triangle" => {
                    let v = |k: &str| verts.get(attr(k)?.parse::<usize>().ok()?).copied();
                    faces.push([v("v1")?, v("v2")?, v("v3")?]);
                    if faces.len() > MAX_FACES {
                        return None;
                    }
                }
                _ => {}
            }
        }
    }
    Some(faces)
}
fn cad(path: &Path, ext: &str) -> Option<Vec<u8>> {
    let dir = tempfile::tempdir().ok()?;
    let import = match ext {
        "step" | "stp" => "testreadstep /input shape",
        "iges" | "igs" => "testreadiges /input shape",
        _ => "restore /input shape",
    };
    let script = format!(
        "pload ALL;{import};incmesh shape 0.003 -relative 1;writestl shape /out/mesh.stl 1"
    );
    let mut cmd = media::sandbox(path, "/input", dir.path(), 768 << 20);
    cmd.args(["DRAWEXE", "-b", "-c", &script]);
    media::output(&mut cmd, 1 << 20)?;
    read(&dir.path().join("mesh.stl"))
}
fn parse(path: &Path) -> Option<Mesh> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut faces = match ext.as_str() {
        "glb" | "gltf" => gltf(&read(path)?, path)?,
        "3mf" => three_mf(path)?,
        _ => {
            let (data, name) = match ext.as_str() {
                "step" | "stp" | "iges" | "igs" | "brep" => (cad(path, &ext)?, "mesh.stl".into()),
                "obj" | "stl" | "dae" => (read(path)?, path.to_owned()),
                _ => return None,
            };
            let scene = mesh_loader::Loader::default()
                .load_from_slice_with_reader(&data, name, |_| {
                    Err(std::io::ErrorKind::NotFound.into())
                })
                .ok()?;
            let mut out = Vec::new();
            for m in scene.meshes {
                if m.faces.len() + out.len() > MAX_FACES {
                    return None;
                }
                for [a, b, c] in m.faces {
                    out.push([
                        Vec3::from(*m.vertices.get(a as usize)?),
                        Vec3::from(*m.vertices.get(b as usize)?),
                        Vec3::from(*m.vertices.get(c as usize)?),
                    ]);
                }
            }
            out
        }
    };
    faces.retain(|f| f.iter().all(|v| v.is_finite()));
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for &p in faces.iter().flatten() {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let center = lo * 0.5 + hi * 0.5;
    let radius = faces
        .iter()
        .flatten()
        .map(|v| (*v - center).length_squared())
        .fold(0., f32::max)
        .sqrt();
    if !radius.is_finite() || radius <= 0. {
        return None;
    }
    let z_up = matches!(
        ext.as_str(),
        "stl" | "3mf" | "step" | "stp" | "iges" | "igs" | "brep"
    );
    for p in faces.iter_mut().flatten() {
        *p = (*p - center) / radius;
        if z_up {
            *p = Vec3::new(p.x, p.z, -p.y)
        }
    }
    Some(Mesh(faces))
}
pub fn export(path: &Path) -> Option<()> {
    let mesh = parse(path)?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for v in mesh.0.iter().flatten() {
        for n in v.to_array() {
            out.write_all(&n.to_le_bytes()).ok()?;
        }
    }
    out.flush().ok()
}

pub fn load(path: &Path, stamp: i64) -> Option<Arc<Mesh>> {
    // Reuse the most recent import when Space follows thumbnail generation.
    type Hot = Option<(PathBuf, i64, Arc<Mesh>)>;
    static LAST: std::sync::Mutex<Hot> = std::sync::Mutex::new(None);
    if let Some((p, t, mesh)) = &*LAST.lock().ok()?
        && p == path
        && *t == stamp
    {
        return Some(mesh.clone());
    }
    let data = media::output(
        Command::new("timeout")
            .args([
                "-k",
                "1s",
                "22s",
                "prlimit",
                "--as=805306368",
                "--cpu=12",
                "--",
            ])
            .arg(std::env::current_exe().ok()?)
            .arg("--newfm-mesh")
            .arg(path),
        36 * MAX_FACES,
    )?;
    if data.is_empty() || !data.len().is_multiple_of(36) {
        return None;
    }
    let mut faces = Vec::with_capacity(data.len() / 36);
    for face in data.chunks_exact(36) {
        let mut f = [Vec3::ZERO; 3];
        for (v, b) in f.iter_mut().zip(face.chunks_exact(12)) {
            *v = Vec3::from_array(std::array::from_fn(|i| {
                f32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap())
            }));
        }
        faces.push(f);
    }
    let mesh = Arc::new(Mesh(faces));
    *LAST.lock().ok()? = Some((path.to_owned(), stamp, mesh.clone()));
    Some(mesh)
}
