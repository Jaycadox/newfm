//! Orthographic software rasterizer. A normal map is the cached thumbnail.
//! Changing light direction is a screen-space pass, independent of mesh size.
use super::*;
use glam::{Mat3, Vec3};
use image::{Rgba, RgbaImage};
pub mod geometry;
use geometry::Mesh;

pub fn supported(ext: &str) -> bool {
    matches!(
        ext,
        "obj" | "stl" | "dae" | "glb" | "gltf" | "3mf" | "step" | "stp" | "iges" | "igs" | "brep"
    )
}
#[derive(Clone, Copy, PartialEq)]
struct Pose {
    yaw: f32,
    pitch: f32,
    zoom: f32,
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            yaw: -0.59,
            pitch: 0.41,
            zoom: 1.,
        }
    }
}
const KEY_LIGHT: [f32; 2] = [-0.48, 0.68];
pub type Map = Arc<RgbaImage>;

fn raster(mesh: &Mesh, pose: Pose, edge: u32) -> Option<RgbaImage> {
    let n = edge as usize;
    let mut depth = vec![f32::NEG_INFINITY; n * n];
    let mut pixels = RgbaImage::new(edge, edge);
    let rotation = Mat3::from_rotation_x(pose.pitch) * Mat3::from_rotation_y(pose.yaw);
    let center = edge as f32 * 0.5;
    let size = pose.zoom * center * 0.94;
    let mut budget = 100_000_000usize;

    for face in &mesh.0 {
        let [a, b, c] = face.map(|p| rotation * p * size + Vec3::splat(center));
        let normal = (b - a).cross(c - a);
        if normal.z.abs() < 1e-6 {
            continue;
        }
        let low = a.min(b).min(c).floor().max(Vec3::ZERO);
        let high = a
            .max(b)
            .max(c)
            .ceil()
            .min(Vec3::splat(edge as f32))
            .max(Vec3::ZERO);
        let (l, r, t, d) = (
            low.x as usize,
            high.x as usize,
            low.y as usize,
            high.y as usize,
        );
        if r <= l || d <= t {
            continue;
        }
        budget = budget.checked_sub((r - l) * (d - t))?;
        let unit = normal.normalize() * normal.z.signum();
        let packed = Rgba([
            (unit.x * 127. + 128.) as u8,
            (unit.y * 127. + 128.) as u8,
            (unit.z * 255.) as u8,
            255,
        ]);
        let ab = b - a;
        let ac = c - a;
        let inv = normal.z.recip();
        for y in t..d {
            let dy = y as f32 + 0.5 - a.y;
            let offset = (n - 1 - y) * n;
            for x in l..r {
                let dx = x as f32 + 0.5 - a.x;
                let u = (dx * ac.y - dy * ac.x) * inv;
                let v = (dy * ab.x - dx * ab.y) * inv;
                if u < 0. || v < 0. || u + v > 1. {
                    continue;
                }
                let z = a.z + u * ab.z + v * ac.z;
                if z > depth[offset + x] {
                    depth[offset + x] = z;
                    pixels.put_pixel(x as u32, (n - 1 - y) as u32, packed);
                }
            }
        }
    }
    Some(pixels)
}

pub fn thumbnail(path: &std::path::Path, stamp: i64) -> Option<RgbaImage> {
    raster(geometry::load(path, stamp)?.as_ref(), Pose::default(), 320)
}

// RGB in the PNG stores signed X/Y and positive Z. Alpha is coverage.
// GPUI consumes BGRA. Produce its final pixels directly in the light pass.
fn shade(map: &RgbaImage, light: [f32; 2]) -> Arc<RenderImage> {
    let light = Vec3::new(light[0] * 1.7, light[1] * 1.7, 0.85).normalize();
    let half = (light + Vec3::Z).normalize();
    let mut out = RgbaImage::new(map.width(), map.height());
    for (p, pixel) in map.pixels().zip(out.pixels_mut()) {
        if p[3] == 0 {
            continue;
        }
        let normal = Vec3::new(
            (p[0] as f32 - 128.) / 127.,
            (p[1] as f32 - 128.) / 127.,
            p[2] as f32 / 255.,
        );
        let diffuse = normal.dot(light).max(0.);
        let specular = normal.dot(half).max(0.).powi(32);
        let rim = (1. - normal.z).powi(3);
        let sky = normal.y * 0.5 + 0.5;
        let value = Vec3::new(27., 42., 62.)
            + Vec3::new(35., 55., 74.) * sky
            + Vec3::new(149., 146., 126.) * diffuse
            + Vec3::splat(84. * specular)
            + Vec3::new(55., 94., 126.) * rim;
        *pixel = Rgba([value.z as u8, value.y as u8, value.x as u8, 255]);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(out)]))
}
pub fn initial(map: &RgbaImage) -> Arc<RenderImage> {
    shade(map, KEY_LIGHT)
}

#[derive(Default)]
pub struct Viewer {
    key: Option<(PathBuf, i64)>,
    mesh: Option<Arc<Mesh>>,
    map: Option<(Pose, Map)>,
    pose: Pose,
    light: [f32; 2],
    pub frame: Option<Arc<RenderImage>>,
    pub failed: bool,
    busy: bool,
    pub drag: Option<Point<Pixels>>,
    token: Arc<()>,
}
impl Viewer {
    pub fn at(&self, path: &PathBuf) -> bool {
        self.key.as_ref().is_some_and(|(p, _)| p == path)
    }
    pub fn matches(&self, path: &PathBuf, stamp: i64) -> bool {
        self.key
            .as_ref()
            .is_some_and(|(p, t)| p == path && *t == stamp)
    }
    pub fn count(&self) -> usize {
        self.mesh.as_ref().map_or(0, |m| m.0.len())
    }
    pub fn clear(&mut self, cx: &mut Context<Browser>) {
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
        *self = Self::default();
    }
    pub fn sync(&mut self, e: Option<&Entry>, cx: &mut Context<Browser>) {
        let Some(e) = e.filter(|e| e.regular && supported(&e.ext)) else {
            if self.key.is_some() {
                self.clear(cx)
            }
            return;
        };
        if self.matches(&e.path, e.stamp) {
            return;
        }
        self.clear(cx);
        self.light = KEY_LIGHT;
        self.key = Some((e.path.clone(), e.stamp));
        self.render(false, cx);
    }
    pub fn hover(
        &mut self,
        path: &PathBuf,
        stamp: i64,
        map: Map,
        light: [f32; 2],
        cx: &mut Context<Browser>,
    ) {
        if !self.matches(path, stamp) {
            self.clear(cx);
            self.key = Some((path.clone(), stamp));
            self.map = Some((self.pose, map));
        }
        if self.light != light || self.frame.is_none() {
            self.light = light;
            self.render(true, cx);
        }
    }
    pub fn zoom(&mut self, factor: f32, cx: &mut Context<Browser>) {
        self.pose.zoom = (self.pose.zoom * factor).clamp(0.35, 4.);
        self.render(false, cx)
    }
    pub fn reset(&mut self, cx: &mut Context<Browser>) {
        self.pose = Pose::default();
        self.light = KEY_LIGHT;
        self.drag = None;
        self.render(false, cx)
    }
    pub fn pointer(&mut self, ev: &MouseMoveEvent, b: Bounds<Pixels>, cx: &mut Context<Browser>) {
        if ev.pressed_button == Some(MouseButton::Left) {
            if let Some(last) = self.drag {
                let d = ev.position - last;
                self.drag = Some(ev.position);
                self.pose.yaw += f32::from(d.x) * 0.011;
                self.pose.pitch += f32::from(d.y) * 0.011;
            }
        } else {
            self.drag = None;
            self.light = direction(ev.position, b);
        }
        self.render(false, cx)
    }

    // At most one job per surface. A stream of pointer events replaces the
    // desired pose/light, never queues a backlog of obsolete frames.
    fn render(&mut self, hover: bool, cx: &mut Context<Browser>) {
        if self.busy || (self.failed && self.mesh.is_none()) {
            return;
        }
        let Some((path, stamp)) = self.key.clone() else {
            return;
        };
        self.busy = true;
        let pose = self.pose;
        let light = self.light;
        let map = self
            .map
            .as_ref()
            .filter(|(p, _)| *p == pose)
            .map(|(_, m)| m.clone());
        let mut mesh = self.mesh.clone();
        let token = Arc::downgrade(&self.token);
        cx.spawn(async move |view, cx| {
            if map.is_none() && mesh.is_none() {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
            }
            if token.strong_count() == 0 {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let map = if let Some(map) = map {
                    map
                } else {
                    if mesh.is_none() {
                        mesh = geometry::load(&path, stamp);
                    }
                    let m = mesh.as_ref()?;
                    // Keep large or highly overlapping assemblies interactive.
                    let edge = if m.0.len() > 200_000 { 448 } else { 720 };
                    Arc::new(raster(m, pose, edge).or_else(|| raster(m, pose, 256))?)
                };
                let frame = shade(&map, light);
                Some((mesh, map, frame))
            });
            let result = task.await;
            if token.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = if hover {
                    &mut s.lit_thumb
                } else {
                    &mut s.model
                };
                v.busy = false;
                if let Some((mesh, map, frame)) = result {
                    v.mesh = mesh;
                    v.map = Some((pose, map));
                    if let Some(old) = v.frame.replace(frame) {
                        cx.drop_image(old, None)
                    }
                    if v.pose != pose || v.light != light {
                        v.render(hover, cx)
                    }
                } else {
                    if v.frame.is_some() {
                        v.pose = v.map.as_ref().map(|(p, _)| *p).unwrap_or_default();
                    } else {
                        v.failed = true;
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }
}
pub fn direction(p: Point<Pixels>, bounds: Bounds<Pixels>) -> [f32; 2] {
    let d = p - bounds.origin;
    [
        (2. * f32::from(d.x) / f32::from(bounds.size.width).max(1.) - 1.).clamp(-1., 1.),
        (1. - 2. * f32::from(d.y) / f32::from(bounds.size.height).max(1.)).clamp(-1., 1.),
    ]
}

#[cfg(test)]
mod tests {
    use super::{Mesh, Pose, Vec3, raster, shade};
    #[test]
    fn depth_and_pose() {
        let far = [
            Vec3::new(-0.7, -0.7, -0.4),
            Vec3::new(0.7, -0.7, -0.4),
            Vec3::new(0., 0.7, -0.4),
        ];
        let mut near = far.map(|p| p + Vec3::Z * 0.8);
        near[0].z = 0.;
        let pose = Pose {
            yaw: 0.,
            pitch: 0.,
            zoom: 1.,
        };
        let a = raster(&Mesh(vec![near, far]), pose, 128).unwrap();
        let b = raster(&Mesh(vec![far, near]), pose, 128).unwrap();
        assert_eq!(a, b);
        assert_ne!(a.get_pixel(64, 64)[0], 128);
        assert_eq!(a.get_pixel(1, 1)[3], 0);
        let rotated = raster(&Mesh(vec![near, far]), Pose::default(), 128).unwrap();
        assert_ne!(a, rotated);
    }

    #[test]
    #[ignore = "release timing sample"]
    fn relight_cost() {
        let map =
            image::RgbaImage::from_fn(320, 320, |x, y| image::Rgba([x as u8, y as u8, 185, 255]));
        let start = std::time::Instant::now();
        for x in 0..200 {
            std::hint::black_box(shade(&map, [x as f32 / 100. - 1., 0.5]));
        }
        eprintln!("320px relight: {:?} mean", start.elapsed() / 200);
    }
}
