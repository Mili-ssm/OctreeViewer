use glam::{DVec3, dcamera};
use viewer_core::{FrustumPlane, SpatialBounds, SpatialFrustum};

use crate::{SceneBounds, VoxelBuildLimits};

pub(crate) const VERTICAL_FOV: f64 = 45.0_f64.to_radians();
const MIN_PITCH: f64 = -89.0_f64.to_radians();
const MAX_PITCH: f64 = 89.0_f64.to_radians();
/// Largest far/near ratio of the render projection; keeps `Depth32Float` (non-reversed)
/// resolution usable at the far end.
const MAX_DEPTH_RATIO: f64 = 1.0e5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraFrame {
    /// Column-major matrix using WebGPU's zero-to-one depth range.
    pub view_projection: [[f32; 4]; 4],
    /// Local scene origin subtracted in the vertex shader before projection.
    pub render_origin: [f32; 4],
}

/// View-projection with the eye at the origin, for the eye-relative cell pool (Task 7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EyeFrame {
    /// Column-major, WebGPU depth range; it expects positions minus `eye`.
    pub view_projection: [[f32; 4]; 4],
    /// The camera eye in scaled local render units, in `f64`: the `PageFrame::eye_scaled` input.
    pub eye: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitCamera {
    target: DVec3,
    distance: f64,
    yaw: f64,
    pitch: f64,
    radius: f64,
    scene_center: DVec3,
    fitted: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: DVec3::ZERO,
            distance: 5.0,
            yaw: 0.0,
            pitch: 0.45,
            radius: 1.0,
            scene_center: DVec3::ZERO,
            fitted: false,
        }
    }
}

/// Number of `f64` values in the `OrbitCamera` transport form.
pub const ORBIT_CAMERA_F64_LEN: usize = 11;

impl OrbitCamera {
    /// Lossless transport form for handing the camera to another worker as a `Float64Array`:
    /// `[target xyz, distance, yaw, pitch, radius, scene_center xyz, fitted (0 or 1)]`.
    pub fn to_f64_array(&self) -> [f64; ORBIT_CAMERA_F64_LEN] {
        let [tx, ty, tz] = self.target.to_array();
        let [cx, cy, cz] = self.scene_center.to_array();
        [
            tx,
            ty,
            tz,
            self.distance,
            self.yaw,
            self.pitch,
            self.radius,
            cx,
            cy,
            cz,
            if self.fitted { 1.0 } else { 0.0 },
        ]
    }

    /// Inverse of [`Self::to_f64_array`]; the round trip preserves every bit.
    pub fn from_f64_array(values: &[f64]) -> Option<Self> {
        let values: &[f64; ORBIT_CAMERA_F64_LEN] = values.try_into().ok()?;
        let fitted = match values[10] {
            0.0 => false,
            1.0 => true,
            _ => return None,
        };
        Some(Self {
            target: DVec3::new(values[0], values[1], values[2]),
            distance: values[3],
            yaw: values[4],
            pitch: values[5],
            radius: values[6],
            scene_center: DVec3::new(values[7], values[8], values[9]),
            fitted,
        })
    }

    pub fn target(&self) -> [f64; 3] {
        self.target.to_array()
    }

    pub fn position(&self) -> [f64; 3] {
        let offset = camera_direction(self.yaw, self.pitch) * self.distance;
        (self.target + offset).to_array()
    }

    /// Sets a camera pose in local render coordinates. Rejects invalid or unrenderable poses.
    pub fn set_pose(&mut self, position: [f64; 3], target: [f64; 3]) -> bool {
        if position
            .iter()
            .chain(&target)
            .any(|value| !value.is_finite())
        {
            return false;
        }
        let target = DVec3::from_array(target);
        let offset = DVec3::from_array(position) - target;
        let distance = offset.length();
        if target.abs().max_element() > f64::from(f32::MAX) * 0.1
            || !distance.is_finite()
            || distance < 0.001
            || distance > f64::from(f32::MAX) * 0.1
        {
            return false;
        }
        let pitch = (offset.z / distance).clamp(-1.0, 1.0).asin();
        let yaw = offset.x.atan2(offset.y).rem_euclid(std::f64::consts::TAU);
        self.target = target;
        self.distance = distance;
        self.yaw = yaw;
        self.pitch = pitch.clamp(MIN_PITCH, MAX_PITCH);
        self.radius = self.radius.max(0.001);
        self.fitted = true;
        true
    }

    /// Re-centers the orbit target while keeping the camera position fixed.
    pub fn set_target(&mut self, target: [f64; 3]) -> bool {
        if target.iter().any(|value| !value.is_finite())
            || target
                .iter()
                .any(|value| value.abs() > f64::from(f32::MAX) * 0.1)
        {
            return false;
        }
        let position = DVec3::from_array(self.position());
        let target = DVec3::from_array(target);
        let offset = position - target;
        let distance = offset.length();
        if !distance.is_finite() || distance < 0.001 || distance > f64::from(f32::MAX) * 0.1 {
            return false;
        }
        self.target = target;
        self.distance = distance;
        self.yaw = offset.x.atan2(offset.y).rem_euclid(std::f64::consts::TAU);
        self.pitch = (offset.z / distance)
            .clamp(-1.0, 1.0)
            .asin()
            .clamp(MIN_PITCH, MAX_PITCH);
        true
    }

    /// Translates camera and target together in local world coordinates.
    pub fn translate(&mut self, delta: [f64; 3]) -> bool {
        if delta.iter().any(|value| !value.is_finite()) {
            return false;
        }
        let target = self.target + DVec3::from_array(delta);
        let position = DVec3::from_array(self.position()) + DVec3::from_array(delta);
        if !target.is_finite()
            || !position.is_finite()
            || target.abs().max_element() > f64::from(f32::MAX) * 0.1
        {
            return false;
        }
        self.target = target;
        true
    }

    /// Flies the camera: `forward` along the view direction projected on the horizontal plane
    /// (derived from `yaw`, so it also works looking straight down), `right` along the screen's
    /// right, `up` along world Z. Amounts are in units of the orbit `distance`; target and eye
    /// move together.
    pub fn fly(&mut self, forward: f64, right: f64, up: f64) -> bool {
        if !forward.is_finite() || !right.is_finite() || !up.is_finite() {
            return false;
        }
        let (sin, cos) = self.yaw.sin_cos();
        let delta = (DVec3::new(-sin, -cos, 0.0) * forward
            + DVec3::new(-cos, sin, 0.0) * right
            + DVec3::Z * up)
            * self.distance;
        self.translate(delta.to_array())
    }

    pub fn set_bird_view(&mut self) {
        self.pitch = MAX_PITCH;
    }

    pub(crate) fn ray(
        &self,
        pixel: [f64; 2],
        viewport: [u32; 2],
    ) -> Option<(DVec3, DVec3, f64, f64)> {
        if viewport.contains(&0)
            || pixel.iter().any(|value| !value.is_finite())
            || pixel[0] < 0.0
            || pixel[1] < 0.0
            || pixel[0] >= f64::from(viewport[0])
            || pixel[1] >= f64::from(viewport[1])
        {
            return None;
        }
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let ndc_x = 2.0 * (pixel[0] + 0.5) / f64::from(viewport[0]) - 1.0;
        let ndc_y = 1.0 - 2.0 * (pixel[1] + 0.5) / f64::from(viewport[1]);
        let forward = -camera_direction(self.yaw, self.pitch);
        let right = DVec3::new(self.yaw.cos(), -self.yaw.sin(), 0.0);
        let up = forward.cross(right).normalize();
        let direction = (forward
            + right * (ndc_x * aspect * (VERTICAL_FOV * 0.5).tan())
            + up * (ndc_y * (VERTICAL_FOV * 0.5).tan()))
        .normalize();
        let origin = self.target + camera_direction(self.yaw, self.pitch) * self.distance;
        let (near, far) = self.clip_distances();
        (origin.is_finite() && direction.is_finite() && near.is_finite() && far.is_finite())
            .then_some((origin, direction, near, far))
    }

    /// Fits a sphere around the scene bounds. Returns false without changing state if input is invalid.
    pub fn fit(&mut self, bounds: SceneBounds, viewport: [u32; 2]) -> bool {
        if viewport[0] == 0
            || viewport[1] == 0
            || bounds
                .min
                .iter()
                .chain(&bounds.max)
                .any(|value| !value.is_finite())
            || (0..3).any(|axis| bounds.min[axis] > bounds.max[axis])
        {
            return false;
        }

        let min = DVec3::from_array(bounds.min);
        let max = DVec3::from_array(bounds.max);
        let target = (min + max) * 0.5;
        let radius = (max - min).length() * 0.5;
        if !target.is_finite()
            || target.abs().max_element() > f64::from(f32::MAX) * 0.1
            || !radius.is_finite()
        {
            return false;
        }
        let radius = radius.max(0.001);
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let tan_vertical = (VERTICAL_FOV * 0.5).tan();
        let tan_horizontal = tan_vertical * aspect;
        let corners = bounds_corners(min, max, target);
        let mut best: Option<(f64, f64, f64)> = None;
        for pitch_degrees in [30.0_f64, 45.0, 60.0, 75.0] {
            let pitch = pitch_degrees.to_radians();
            for yaw_degrees in (0..360).step_by(45) {
                let yaw = f64::from(yaw_degrees).to_radians();
                let direction = camera_direction(yaw, pitch);
                let right = DVec3::new(yaw.cos(), -yaw.sin(), 0.0);
                let forward = -direction;
                let up = forward.cross(right).normalize();
                let mut distance = radius * 0.005;
                let mut max_depth_offset = f64::NEG_INFINITY;
                for corner in &corners {
                    let depth_offset = corner.dot(direction);
                    max_depth_offset = max_depth_offset.max(depth_offset);
                    let horizontal = corner.dot(right).abs() / tan_horizontal;
                    let vertical = corner.dot(up).abs() / tan_vertical;
                    distance = distance.max(depth_offset + horizontal);
                    distance = distance.max(depth_offset + vertical);
                }
                distance = distance.max(max_depth_offset + radius * 0.005) * 1.04;
                let occupancy = projected_bounds_area(
                    &corners,
                    direction,
                    right,
                    up,
                    distance,
                    tan_horizontal,
                    tan_vertical,
                );
                if occupancy.is_finite()
                    && best.is_none_or(|(best_occupancy, _, _)| occupancy > best_occupancy)
                {
                    best = Some((occupancy, yaw, pitch));
                }
            }
        }
        let Some((_, yaw, pitch)) = best else {
            return false;
        };
        let direction = camera_direction(yaw, pitch);
        let right = DVec3::new(yaw.cos(), -yaw.sin(), 0.0);
        let up = (-direction).cross(right).normalize();
        let mut distance = radius * 0.005;
        let mut max_depth_offset = f64::NEG_INFINITY;
        for corner in &corners {
            let depth_offset = corner.dot(direction);
            max_depth_offset = max_depth_offset.max(depth_offset);
            distance = distance.max(depth_offset + corner.dot(right).abs() / tan_horizontal);
            distance = distance.max(depth_offset + corner.dot(up).abs() / tan_vertical);
        }
        distance = distance.max(max_depth_offset + radius * 0.005) * 1.04;
        if !distance.is_finite() || distance > f64::from(f32::MAX) * 0.1 {
            return false;
        }

        self.target = target;
        self.radius = radius;
        self.scene_center = target;
        self.distance = distance;
        self.yaw = yaw;
        self.pitch = pitch;
        self.fitted = true;
        true
    }

    /// Rotates by normalized pointer deltas; one full viewport width is one full turn.
    pub fn orbit(&mut self, delta_x: f64, delta_y: f64) -> bool {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return false;
        }
        self.yaw = (self.yaw - delta_x.rem_euclid(1.0) * std::f64::consts::TAU)
            .rem_euclid(std::f64::consts::TAU);
        self.pitch = (self.pitch + delta_y.clamp(-1.0, 1.0) * std::f64::consts::PI)
            .clamp(MIN_PITCH, MAX_PITCH);
        true
    }

    /// Pans by pointer deltas normalized to the viewport dimensions.
    pub fn pan(&mut self, delta_x: f64, delta_y: f64, viewport: [u32; 2]) -> bool {
        if !delta_x.is_finite() || !delta_y.is_finite() || viewport[0] == 0 || viewport[1] == 0 {
            return false;
        }
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let right = DVec3::new(self.yaw.cos(), -self.yaw.sin(), 0.0);
        let direction = DVec3::new(
            -self.yaw.sin() * self.pitch.cos(),
            -self.yaw.cos() * self.pitch.cos(),
            -self.pitch.sin(),
        );
        let up = direction.cross(right).normalize();
        let half_height = self.distance * (VERTICAL_FOV * 0.5).tan();
        let pan =
            right * (-delta_x * half_height * 2.0 * aspect) + up * (delta_y * half_height * 2.0);
        if !pan.is_finite() {
            return false;
        }
        let target = self.target + pan;
        if !target.is_finite() || target.abs().max_element() > f64::from(f32::MAX) * 0.1 {
            return false;
        }
        self.target = target;
        true
    }

    /// Applies an exponential zoom delta; positive values move away from the scene.
    pub fn zoom(&mut self, delta: f64) -> bool {
        if !delta.is_finite() {
            return false;
        }
        let factor = delta.clamp(-20.0, 20.0).exp();
        let max_distance = (self.radius * 1.0e6)
            .max(1.0)
            .min(f64::from(f32::MAX) * 0.1);
        let min_distance = (self.radius * 0.01).max(0.001).min(max_distance);
        self.distance = (self.distance * factor).clamp(min_distance, max_distance);
        true
    }

    pub fn frame(&self, viewport: [u32; 2]) -> Option<CameraFrame> {
        if viewport[0] == 0 || viewport[1] == 0 {
            return None;
        }
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let offset = DVec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.yaw.cos() * self.pitch.cos(),
            self.pitch.sin(),
        ) * self.distance;
        let (near, far) = self.clip_distances();
        let view = dcamera::rh::view::look_at_mat4(offset, DVec3::ZERO, DVec3::Z);
        // WebGPU uses Y-up and depth [0, 1], unlike the Vulkan projection helper.
        let projection = dcamera::rh::proj::directx::perspective(VERTICAL_FOV, aspect, near, far);
        let matrix = (projection * view).as_mat4().to_cols_array_2d();
        let origin = self.target.as_vec3().to_array();
        if matrix.iter().flatten().any(|value| !value.is_finite())
            || origin.iter().any(|value| !value.is_finite())
        {
            return None;
        }
        Some(CameraFrame {
            view_projection: matrix,
            render_origin: [origin[0], origin[1], origin[2], 0.0],
        })
    }

    /// Same view and projection as [`Self::frame`] but looking from the origin towards `-offset`,
    /// so a point is projected as `position - eye`. Cells keep their precision near the eye
    /// because the subtraction happens in `f64` on the CPU, not in the matrix.
    pub fn eye_frame(&self, viewport: [u32; 2]) -> Option<EyeFrame> {
        if viewport[0] == 0 || viewport[1] == 0 {
            return None;
        }
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let offset = DVec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.yaw.cos() * self.pitch.cos(),
            self.pitch.sin(),
        ) * self.distance;
        let (near, far) = self.clip_distances();
        let view = dcamera::rh::view::look_at_mat4(DVec3::ZERO, -offset, DVec3::Z);
        let projection = dcamera::rh::proj::directx::perspective(VERTICAL_FOV, aspect, near, far);
        let matrix = (projection * view).as_mat4().to_cols_array_2d();
        let eye = self.position();
        if matrix.iter().flatten().any(|value| !value.is_finite())
            || eye.iter().any(|value| !value.is_finite())
        {
            return None;
        }
        Some(EyeFrame {
            view_projection: matrix,
            eye,
        })
    }

    /// Builds the current view frustum in local render coordinates.
    pub fn spatial_frustum(&self, viewport: [u32; 2]) -> Option<SpatialFrustum> {
        self.spatial_frustum_with_near(viewport, self.clip_distances().0)
    }

    fn spatial_frustum_with_near(&self, viewport: [u32; 2], near: f64) -> Option<SpatialFrustum> {
        if viewport[0] == 0 || viewport[1] == 0 {
            return None;
        }
        let (position, forward, right, up) = self.basis();
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let horizontal_half_fov = ((VERTICAL_FOV * 0.5).tan() * aspect).atan();
        let far = self.clip_distances().1;
        let side_planes = [
            forward * horizontal_half_fov.cos() + right * horizontal_half_fov.sin(),
            forward * horizontal_half_fov.cos() - right * horizontal_half_fov.sin(),
            forward * (VERTICAL_FOV * 0.5).cos() + up * (VERTICAL_FOV * 0.5).sin(),
            forward * (VERTICAL_FOV * 0.5).cos() - up * (VERTICAL_FOV * 0.5).sin(),
        ];
        let mut planes = side_planes
            .into_iter()
            .map(|normal| plane(normal, position))
            .collect::<Option<Vec<_>>>()?;
        planes.push(plane(forward, position + forward * near)?);
        planes.push(plane(-forward, position + forward * far)?);
        SpatialFrustum::new(planes).ok()
    }

    /// Screen-space error in pixels of a node whose representative cell has edge `spacing`
    /// (dataset units): the single metric behind LOD selection and pending-block priority.
    ///
    /// The cell is assumed to sit at the node's nearest point, so the depth is the minimum
    /// view-space depth over the eight AABB corners (clamped to `lod_min_depth`), and the
    /// off-axis factor bounds the stretch of an edge at the viewport corners. This keeps the
    /// result an upper bound of `projected_voxel_edge_pixels` for any such cell in the node.
    pub fn projected_error_pixels(
        &self,
        bounds: SpatialBounds,
        spacing: f64,
        coordinate_origin: [f64; 3],
        viewport: [u32; 2],
    ) -> f64 {
        if viewport[0] == 0 || viewport[1] == 0 || !spacing.is_finite() || spacing < 0.0 {
            return f64::INFINITY;
        }
        // Hierarchy bounds use dataset coordinates; the renderer camera uses local ones.
        let (position, forward, _, _) = self.basis();
        let nearest_depth = (0..8)
            .map(|index| {
                let corner = DVec3::from_array(std::array::from_fn(|axis| {
                    (if index & (1 << axis) == 0 {
                        bounds.min()[axis]
                    } else {
                        bounds.max()[axis]
                    }) - coordinate_origin[axis]
                }));
                (corner - position).dot(forward)
            })
            .fold(f64::INFINITY, f64::min)
            .max(self.lod_min_depth());
        let aspect = f64::from(viewport[0]) / f64::from(viewport[1]);
        let tan_vertical = (VERTICAL_FOV * 0.5).tan();
        let tan_horizontal = tan_vertical * aspect;
        let off_axis_scale = (1.0 + tan_vertical.powi(2) + tan_horizontal.powi(2)).sqrt();
        spacing * f64::from(viewport[1]) * off_axis_scale / (2.0 * tan_vertical * nearest_depth)
    }

    /// Maximum length of the twelve projected cube edges, in framebuffer pixels.
    /// Uses actual perspective depth, independently of geometric-error bounds.
    pub fn projected_voxel_edge_pixels(
        &self,
        bounds: SpatialBounds,
        coordinate_origin: [f64; 3],
        viewport: [u32; 2],
    ) -> f64 {
        if viewport.contains(&0) {
            return f64::INFINITY;
        }
        let (position, forward, right, up) = self.basis();
        let focal = f64::from(viewport[1]) / (2.0 * (VERTICAL_FOV * 0.5).tan());
        let mut projected = [[0.0; 2]; 8];
        for (index, pixel) in projected.iter_mut().enumerate() {
            let corner = DVec3::from_array(std::array::from_fn(|axis| {
                (if index & (1 << axis) == 0 {
                    bounds.min()[axis]
                } else {
                    bounds.max()[axis]
                }) - coordinate_origin[axis]
            }));
            let offset = corner - position;
            let depth = offset.dot(forward);
            if depth <= 0.0 {
                return f64::INFINITY;
            }
            *pixel = [
                focal * offset.dot(right) / depth,
                focal * offset.dot(up) / depth,
            ];
        }
        let mut maximum: f64 = 0.0;
        for index in 0..8 {
            for axis in 0..3 {
                let other = index ^ (1 << axis);
                maximum = maximum.max(
                    (projected[index][0] - projected[other][0])
                        .hypot(projected[index][1] - projected[other][1]),
                );
            }
        }
        maximum
    }

    /// Unit view direction, in the same units as `position`.
    pub(crate) fn forward(&self) -> [f64; 3] {
        self.basis().1.to_array()
    }

    /// Unit `(right, up)` image axes, in the same units as `position`.
    pub(crate) fn right_up(&self) -> ([f64; 3], [f64; 3]) {
        let (_, _, right, up) = self.basis();
        (right.to_array(), up.to_array())
    }

    fn basis(&self) -> (DVec3, DVec3, DVec3, DVec3) {
        let offset = DVec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.yaw.cos() * self.pitch.cos(),
            self.pitch.sin(),
        ) * self.distance;
        let position = self.target + offset;
        let forward = -offset.normalize();
        let right = DVec3::new(self.yaw.cos(), -self.yaw.sin(), 0.0).normalize();
        let up = forward.cross(right).normalize();
        (position, forward, right, up)
    }

    /// Depth below which the LOD error stops growing. It deliberately ignores the render near
    /// plane: lowering that one must not make selection refine ~100x more near the camera.
    fn lod_min_depth(&self) -> f64 {
        let (position, forward, _, _) = self.basis();
        let center_depth = (self.scene_center - position).dot(forward);
        (center_depth - self.radius * 1.2)
            .max(self.radius * 0.001)
            .max(0.001)
    }

    /// `lod_min_depth` for the LOD probes of the cell cut.
    pub(crate) fn lod_near_depth(&self) -> f64 {
        self.lod_min_depth()
    }

    pub fn clip_distances(&self) -> (f64, f64) {
        // Panning/recentering moves the orbit pivot, not the dataset bounds.
        let (position, forward, _, _) = self.basis();
        let center_depth = (self.scene_center - position).dot(forward);
        // The bounding sphere is the nearest-geometry bound the camera knows; inside it the
        // near plane drops to the depth-precision floor so ground at ~1 m is not clipped.
        let far = (center_depth + self.radius * 2.0).max(1.0e-3);
        let near = (center_depth - self.radius * 1.2).max(far / MAX_DEPTH_RATIO);
        (near, far.max(near * 2.0))
    }

    pub fn is_fitted(&self) -> bool {
        self.fitted
    }
}

fn camera_direction(yaw: f64, pitch: f64) -> DVec3 {
    DVec3::new(
        yaw.sin() * pitch.cos(),
        yaw.cos() * pitch.cos(),
        pitch.sin(),
    )
}

fn bounds_corners(min: DVec3, max: DVec3, target: DVec3) -> [DVec3; 8] {
    std::array::from_fn(|index| {
        DVec3::new(
            if index & 1 == 0 { min.x } else { max.x },
            if index & 2 == 0 { min.y } else { max.y },
            if index & 4 == 0 { min.z } else { max.z },
        ) - target
    })
}

fn projected_bounds_area(
    corners: &[DVec3; 8],
    direction: DVec3,
    right: DVec3,
    up: DVec3,
    distance: f64,
    tan_horizontal: f64,
    tan_vertical: f64,
) -> f64 {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for corner in corners {
        let depth = distance - corner.dot(direction);
        if !depth.is_finite() || depth <= 0.0 {
            return 0.0;
        }
        let x = corner.dot(right) / depth / tan_horizontal;
        let y = corner.dot(up) / depth / tan_vertical;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    (max_x - min_x) * (max_y - min_y)
}

/// Everything the LOD and voxel-build path needs from a view, without any GPU state.
///
/// The camera lives in local render coordinates (dataset units minus the coordinate origin,
/// times `visual_scale`); hierarchy bounds and frusta are exposed in dataset or local units as
/// the callers need. Plain data, so it can be built and sent off the render thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewProjection {
    camera: OrbitCamera,
    viewport: [u32; 2],
    visual_scale: f64,
    build_limits: VoxelBuildLimits,
}

impl ViewProjection {
    pub fn new(
        camera: OrbitCamera,
        viewport: [u32; 2],
        visual_scale: f64,
        build_limits: VoxelBuildLimits,
    ) -> Self {
        Self {
            camera,
            viewport,
            visual_scale,
            build_limits,
        }
    }

    pub fn camera(&self) -> OrbitCamera {
        self.camera
    }

    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    pub fn visual_scale(&self) -> f64 {
        self.visual_scale
    }

    /// Effective voxel construction limits (already capped by the GPU instance budget).
    pub fn voxel_build_limits(&self) -> VoxelBuildLimits {
        self.build_limits
    }

    /// Camera frustum relative to `coordinate_origin` (dataset units); `[0.0; 3]` gives the
    /// frustum in local scaled units.
    pub fn spatial_frustum(&self, coordinate_origin: [f64; 3]) -> Option<SpatialFrustum> {
        let frustum = self.camera.spatial_frustum(self.viewport)?;
        let planes = frustum
            .planes()
            .iter()
            .map(|plane| {
                let normal = plane
                    .normal()
                    .map(|component| component * self.visual_scale);
                FrustumPlane::new(
                    normal,
                    plane.offset()
                        - (0..3)
                            .map(|axis| normal[axis] * coordinate_origin[axis])
                            .sum::<f64>(),
                )
                .ok()
            })
            .collect::<Option<Vec<_>>>()?;
        SpatialFrustum::new(planes).ok()
    }

    fn local_bounds(
        &self,
        bounds: SpatialBounds,
        coordinate_origin: [f64; 3],
    ) -> Option<SpatialBounds> {
        let min = std::array::from_fn(|axis| {
            (bounds.min()[axis] - coordinate_origin[axis]) * self.visual_scale
        });
        let max = std::array::from_fn(|axis| {
            (bounds.max()[axis] - coordinate_origin[axis]) * self.visual_scale
        });
        SpatialBounds::new(min, max).ok()
    }

    /// Screen-space error of a node's representative cell (`spacing`, dataset units).
    pub fn projected_error_pixels(
        &self,
        bounds: SpatialBounds,
        spacing: f64,
        coordinate_origin: [f64; 3],
    ) -> f64 {
        let Some(bounds) = self.local_bounds(bounds, coordinate_origin) else {
            return f64::INFINITY;
        };
        self.camera.projected_error_pixels(
            bounds,
            spacing * self.visual_scale,
            [0.0; 3],
            self.viewport,
        )
    }

    pub fn projected_voxel_edge_pixels(
        &self,
        bounds: SpatialBounds,
        coordinate_origin: [f64; 3],
    ) -> f64 {
        let Some(bounds) = self.local_bounds(bounds, coordinate_origin) else {
            return f64::INFINITY;
        };
        self.camera
            .projected_voxel_edge_pixels(bounds, [0.0; 3], self.viewport)
    }
}

fn plane(normal: DVec3, point: DVec3) -> Option<FrustumPlane> {
    let normal = normal.normalize();
    FrustumPlane::new(normal.to_array(), -normal.dot(point)).ok()
}

#[cfg(test)]
mod t4_diagnosis;

#[cfg(test)]
#[path = "camera_tests.rs"]
mod tests;
