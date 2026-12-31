//! Read only the referenced ZIP parts, never extract files to the host.
use super::{MAX_BYTES, MAX_FACES, Mat4, Path, Read, Triangle, Vec3, fs};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use std::collections::HashMap;
use zip::ZipArchive;

#[derive(Default)]
struct Object {
    faces: Vec<Triangle>,
    children: Vec<Instance>,
}
#[derive(Clone)]
struct Instance {
    part: String,
    id: u32,
    transform: Mat4,
}
#[derive(Default)]
struct Part {
    objects: HashMap<u32, Object>,
    build: Vec<Instance>,
}

// Package references may be absolute or relative to the containing model.
fn resolve(base: &str, target: &str) -> Option<String> {
    if target.contains([':', '\\', '?', '#']) {
        return None;
    }
    let mut parts = Vec::new();
    if !target.starts_with('/') {
        parts.extend(base.split('/'));
        parts.pop();
    }
    for segment in target.split('/') {
        match segment {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/").to_ascii_lowercase())
}

fn instance(node: &BytesStart, part: &str) -> Option<Instance> {
    let mut id = None;
    let mut target = part.to_owned();
    let mut transform = Mat4::IDENTITY;
    for attr in node.attributes() {
        let attr = attr.ok()?;
        let text = attr.normalized_value(XmlVersion::Implicit1_0).ok()?;
        match attr.key.local_name().as_ref() {
            b"objectid" => id = Some(text.parse().ok()?),
            b"path" => target = resolve(part, &text)?,
            b"transform" => {
                // 3MF uses row vectors. Its 4x3 rows are glam's affine columns.
                let mut numbers = text.split_ascii_whitespace();
                let mut matrix = Mat4::IDENTITY.to_cols_array();
                for column in matrix.chunks_exact_mut(4) {
                    for value in &mut column[..3] {
                        *value = numbers.next()?.parse().ok()?;
                    }
                }
                if numbers.next().is_some() {
                    return None;
                }
                transform = Mat4::from_cols_array(&matrix);
                if !transform.is_finite() {
                    return None;
                }
            }
            _ => (),
        }
    }
    Some(Instance {
        part: target,
        id: id?,
        transform,
    })
}

// Parse each vertex/index triplet in one pass without allocating XML nodes.
fn triple<T: std::str::FromStr>(node: &BytesStart, keys: [&[u8]; 3]) -> Option<[T; 3]> {
    let mut values = [None, None, None];
    for attr in node.attributes() {
        let attr = attr.ok()?;
        if let Some(i) = keys.iter().position(|k| *k == attr.key.as_ref()) {
            values[i] = Some(std::str::from_utf8(&attr.value).ok()?.parse().ok()?);
        }
    }
    let [a, b, c] = values;
    Some([a?, b?, c?])
}

fn parse(bytes: &[u8], name: &str) -> Option<Part> {
    let mut reader = Reader::from_reader(bytes);
    let mut part = Part::default();
    let mut vertices = Vec::new();
    let mut current = None;
    let mut object = Object::default();
    let mut build = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(node) | Event::Empty(node) => match node.local_name().as_ref() {
                b"object" => {
                    if current.is_some() {
                        return None;
                    }
                    let id = node.try_get_attribute("id").ok()??;
                    current = Some(std::str::from_utf8(&id.value).ok()?.parse().ok()?);
                    vertices.clear();
                }
                b"vertex" => {
                    if vertices.len() >= 3 * MAX_FACES {
                        return None;
                    }
                    vertices.push(Vec3::from_array(triple(&node, [b"x", b"y", b"z"])?));
                }
                b"triangle" => {
                    if object.faces.len() >= MAX_FACES {
                        return None;
                    }
                    let [a, b, c]: [usize; 3] = triple(&node, [b"v1", b"v2", b"v3"])?;
                    object
                        .faces
                        .push([*vertices.get(a)?, *vertices.get(b)?, *vertices.get(c)?]);
                }
                b"component" => object.children.push(instance(&node, name)?),
                b"build" => build = true,
                b"item" if build => part.build.push(instance(&node, name)?),
                _ => (),
            },
            Event::End(node) if node.local_name().as_ref() == b"object" => {
                if part
                    .objects
                    .insert(current.take()?, std::mem::take(&mut object))
                    .is_some()
                {
                    return None;
                }
            }
            Event::End(node) if node.local_name().as_ref() == b"build" => build = false,
            Event::DocType(_) => return None,
            Event::Eof => break,
            _ => (),
        }
    }
    current.is_none().then_some(part)
}

struct Package {
    archive: ZipArchive<fs::File>,
    names: HashMap<String, usize>,
    remaining: usize,
}
impl Package {
    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let file = self.archive.by_index(*self.names.get(name)?).ok()?;
        let len = usize::try_from(file.size()).ok()?;
        self.remaining = self.remaining.checked_sub(len)?;
        let mut bytes = Vec::with_capacity(len);
        file.take(len as u64 + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() == len).then_some(bytes)
    }
    fn root(&mut self) -> Option<String> {
        if self.names.contains_key("_rels/.rels") {
            let data = self.read("_rels/.rels")?;
            let doc = roxmltree::Document::parse(std::str::from_utf8(&data).ok()?).ok()?;
            for rel in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
                if rel
                    .attribute("Type")
                    .is_some_and(|v| v.ends_with("/3dmodel"))
                {
                    if rel.attribute("TargetMode") == Some("External") {
                        return None;
                    }
                    return resolve("", rel.attribute("Target")?);
                }
            }
        }
        let default = "3d/3dmodel.model";
        if self.names.contains_key(default) {
            return Some(default.into());
        }
        self.names
            .keys()
            .filter(|n| n.ends_with(".model"))
            .min()
            .cloned()
    }
}

pub(super) fn load(path: &Path) -> Option<Vec<Triangle>> {
    let archive = ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    let mut names = HashMap::new();
    for (index, name) in archive.file_names().enumerate() {
        let key = name.trim_start_matches('/').to_ascii_lowercase();
        if (key.ends_with(".model") || key == "_rels/.rels") && names.insert(key, index).is_some() {
            return None;
        }
    }
    let mut package = Package {
        archive,
        names,
        remaining: MAX_BYTES,
    };
    let root = package.root()?;
    let mut main = parse(&package.read(&root)?, &root)?;
    // Some mesh exporters omit the build list. Preserve their raw geometry
    // without adding unused resources to projects that do declare a build.
    if main.build.is_empty() {
        for (&id, object) in &main.objects {
            if !object.faces.is_empty() {
                main.build.push(Instance {
                    part: root.clone(),
                    id,
                    transform: Mat4::IDENTITY,
                });
            }
        }
    }
    let mut stack: Vec<_> = std::mem::take(&mut main.build)
        .into_iter()
        .map(|i| (i, Mat4::IDENTITY, 0))
        .collect();
    let mut parts = HashMap::from([(root, main)]);
    let mut faces = Vec::new();
    let mut remaining = 100_000usize;
    while let Some((item, parent, depth)) = stack.pop() {
        remaining = remaining.checked_sub(1)?;
        if depth > 64 || stack.len() > remaining {
            return None;
        }
        if !parts.contains_key(&item.part) {
            let part = parse(&package.read(&item.part)?, &item.part)?;
            parts.insert(item.part.clone(), part);
        }
        let obj = parts.get(&item.part)?.objects.get(&item.id)?;
        if faces.len() + obj.faces.len() > MAX_FACES || obj.children.len() > remaining - stack.len()
        {
            return None;
        }
        let world = parent * item.transform;
        faces.extend(
            obj.faces
                .iter()
                .map(|face| face.map(|v| world.transform_point3(v))),
        );
        stack.extend(
            obj.children
                .iter()
                .cloned()
                .map(|child| (child, world, depth + 1)),
        );
    }
    (!faces.is_empty()).then_some(faces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    const MESH: &str = r#"<object id="7"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/>
        </vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#;

    fn package(parts: &[(&str, &str)]) -> tempfile::NamedTempFile {
        let file = tempfile::Builder::new().suffix(".3MF").tempfile().unwrap();
        let mut zip = zip::ZipWriter::new(file.as_file());
        for (path, xml) in parts {
            zip.start_file(
                *path,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        file
    }
    #[test]
    fn repeated_parts_are_placed_in_build_space() {
        let parts = format!("<model><resources>{MESH}</resources><build/></model>");
        let file = package(&[
            (
                "_rels/.rels",
                r#"<Relationships><Relationship Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" Target="/3D/Scene.model"/></Relationships>"#,
            ),
            (
                "3D/Scene.model",
                r#"<model xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06"><resources>
                <object id="1"><components>
                <component objectid="7" p:path="/3D/Objects/piece.model" transform="1 0 0 0 1 0 0 0 1 2 0 0"/>
                <component objectid="7" p:path="Objects/piece.model"/>
                </components></object></resources><build>
                <item objectid="1" transform="0 1 0 -1 0 0 0 0 1 5 6 7"/>
                </build></model>"#,
            ),
            ("3D/Objects/Piece.model", &parts),
            ("3D/3dmodel.model", "unused"),
        ]);
        let faces = load(file.path()).unwrap();
        assert_eq!(faces.len(), 2);
        assert!(faces.contains(&[
            Vec3::new(5., 8., 7.),
            Vec3::new(5., 9., 7.),
            Vec3::new(4., 8., 7.)
        ]));
        assert!(faces.iter().any(|t| t[0] == Vec3::new(5., 6., 7.)));
        assert_eq!(super::super::parse(file.path()).unwrap().0.len(), 2);
    }
    #[test]
    fn single_part_build_ignores_unreferenced_objects() {
        let xml = format!(
            r#"<model><resources>{MESH}{}</resources><build><item objectid="7"/></build></model>"#,
            MESH.replace("id=\"7\"", "id=\"8\"")
        );
        let file = package(&[("3D/3dmodel.model", &xml)]);
        assert_eq!(load(file.path()).unwrap(), [[Vec3::ZERO, Vec3::X, Vec3::Y]]);
    }
    #[test]
    fn mesh_only_export() {
        let xml = format!("<model><resources>{MESH}</resources></model>");
        let file = package(&[("3D/3dmodel.model", &xml)]);
        assert_eq!(load(file.path()).unwrap(), [[Vec3::ZERO, Vec3::X, Vec3::Y]]);
    }
    #[test]
    fn reject_cycles_bad_indices_and_external_parts() {
        assert!(resolve("3D/root.model", "../../outside.model").is_none());
        assert!(resolve("3D/root.model", "https://example.com/remote.model").is_none());
        for object in [
            MESH.replace("v3=\"2\"", "v3=\"3\""),
            r#"<object id="7"><components><component objectid="7"/></components></object>"#.into(),
        ] {
            let xml = format!(
                r#"<model><resources>{object}</resources><build><item objectid="7"/></build></model>"#
            );
            let file = package(&[("3D/3dmodel.model", &xml)]);
            assert!(load(file.path()).is_none());
        }
    }
}
