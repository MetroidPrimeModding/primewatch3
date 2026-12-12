use glam::{Mat4, Quat, Vec2, Vec3, Vec4};

use crate::gl::immediate::ImmediateModeBuffer;

use crate::gl::shapes;

use super::super::WorldRenderer;
use super::super::types::{PlayerGhost, VelocityDisplay};

/// The `drawPlayer` speed-indicator colour ladder: red when the angle between
/// facing and movement exceeds 90° (or is NaN), otherwise a green ramp that
/// flips to cyan past 95%.
pub(crate) fn player_speed_color(angle: f32) -> Vec4 {
  let half_pi = std::f32::consts::FRAC_PI_2;
  if angle.abs() > half_pi || angle.is_nan() {
    return Vec4::new(1.0, 0.0, 0.0, 1.0);
  }
  let percent = angle / half_pi;
  if percent > 0.95 {
    Vec4::new(0.0, 1.0, 1.0, 1.0)
  } else {
    Vec4::new(0.0, percent * 0.5 + 0.5, 0.0, 1.0)
  }
}

/// World units drawn per unit of velocity.
const VELOCITY_SCALE: f32 = 0.3;
/// The player's forward/back speed cap, in velocity units.
const FORWARD_SPEED_CAP: f32 = 16.5;

/// A line from `from` to `to` with a two-stroke arrowhead at `to`, the head
/// lying in the XY plane (rotated about Z). The head scales with the shaft so
/// short vectors stay legible, capped so long ones don't get huge heads.
fn add_flat_arrow(buf: &mut ImmediateModeBuffer, from: Vec3, to: Vec3) {
  buf.add_line(from, to);
  let shaft = to - from;
  let len = shaft.length();
  if len < 1e-4 {
    return;
  }
  let back = -shaft / len * (len * 0.25).min(0.3);
  for angle in [0.5f32, -0.5] {
    buf.add_line(to, to + Quat::from_rotation_z(angle) * back);
  }
}

impl WorldRenderer {
  /// Selects the opaque or translucent player buffer by `translucent`, sets its
  /// transform, and pushes `verts` — the `buf = color.a < 0.99 ? … : …` pattern
  /// from `drawPlayer`. These buffers are drawn with `bind_group_noclip` so the
  /// near-player bayer cutout in `fs_mesh` leaves the player / ghost models
  /// alone.
  fn player_buf_add_tris(&mut self, translucent: bool, transform: Mat4, verts: &[crate::gl::Vert]) {
    let buf = if translucent {
      &mut self.player_translucent_render_buff
    } else {
      &mut self.player_render_buff
    };
    buf.set_transform(transform);
    buf.add_tris(verts);
  }

  /// `WorldRenderer::drawPlayer`. The collision shape goes to the opaque or
  /// translucent buffer by `color.a`; the speed indicator is always on the
  /// opaque `render_buff`.
  pub(in super::super) fn draw_player(&mut self, ghost: &PlayerGhost, color: Vec4) {
    let translucent = color.w < 0.99;

    if ghost.is_morphed {
      let model = Mat4::from_translation(ghost.position + Vec3::new(0.0, 0.0, 0.7))
        * Mat4::from_quat(ghost.orientation);
      let tris = shapes::generate_sphere(Vec3::ZERO, 0.7, color);
      self.player_buf_add_tris(translucent, model, &tris);
    } else {
      let tris = shapes::generate_cube(Vec3::new(-0.5, -0.5, 0.0), Vec3::new(0.5, 0.5, 2.7), color);
      self.player_buf_add_tris(translucent, Mat4::from_translation(ghost.position), &tris);
    }

    // Speed indicator — always on the opaque `render_buff`.
    let forward3 = (ghost.orientation * Vec3::Y).normalize();
    let forward = Vec2::new(forward3.x, forward3.y);
    let v = ghost.velocity * VELOCITY_SCALE;

    match self.velocity_display {
      VelocityDisplay::Off => {}
      VelocityDisplay::Line => {
        let z = if ghost.is_morphed { 0.7 } else { 2.7 / 2.0 };
        self.render_buff.set_transform(Mat4::from_translation(
          ghost.position + Vec3::new(0.0, 0.0, z),
        ));
        let movement3 = ghost.velocity.normalize();
        let movement = Vec2::new(movement3.x, movement3.y);
        let angle = (forward.dot(movement) / (forward.length() * movement.length())).acos();
        self
          .render_buff
          .set_color(player_speed_color(angle).to_array());
        self.render_buff.add_line(Vec3::ZERO, v);
      }
      VelocityDisplay::Components => {
        self
          .render_buff
          .set_transform(Mat4::from_translation(ghost.position));
        self.draw_velocity_components(v, forward);
      }
    }
  }

  /// `v`'s horizontal part split along the player's yaw, as a right triangle
  /// at the feet: left/right from the origin, forward/back from its tip, and
  /// the horizontal velocity as the hypotenuse. The forward/back line is
  /// extended in dark gray up to [`FORWARD_SPEED_CAP`], or crossed by a gray
  /// tick at the cap when over it. `forward` is the facing projected onto XY
  /// (not normalized).
  fn draw_velocity_components(&mut self, v: Vec3, forward: Vec2) {
    // Pitch/roll are ignored so the triangle stays in the horizontal plane.
    let fwd = forward.try_normalize().unwrap_or(Vec2::Y).extend(0.0);
    let right = fwd.cross(Vec3::Z);
    let f = fwd * v.dot(fwd);
    let r = right * v.dot(right);
    let buf = &mut self.render_buff;

    buf.set_color([0.2, 1.0, 0.2, 1.0]);
    add_flat_arrow(buf, Vec3::ZERO, r);
    // Where the forward/back component would sit at the speed cap, on the
    // side the player is currently moving (forward when stationary).
    let forward_speed = v.dot(fwd);
    let cap_len = FORWARD_SPEED_CAP * VELOCITY_SCALE;
    let cap = r + fwd * cap_len.copysign(forward_speed);
    if forward_speed.abs() < cap_len {
      buf.set_color([0.3, 0.3, 0.3, 1.0]);
      buf.add_line(f + r, cap);
    } else {
      let tick = right * cap_len * 0.25;
      buf.set_color([0.6, 0.6, 0.6, 1.0]);
      buf.add_line(cap - tick, cap + tick);
    }

    buf.set_color([1.0, 0.2, 0.2, 1.0]);
    add_flat_arrow(buf, r, f + r);
    buf.set_color([1.0, 1.0, 1.0, 1.0]);
    add_flat_arrow(buf, Vec3::ZERO, f + r);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn player_speed_color_ladder() {
    let half_pi = std::f32::consts::FRAC_PI_2;
    // > 90deg -> red
    assert_eq!(
      player_speed_color(half_pi + 0.1),
      Vec4::new(1.0, 0.0, 0.0, 1.0)
    );
    // NaN -> red
    assert_eq!(player_speed_color(f32::NAN), Vec4::new(1.0, 0.0, 0.0, 1.0));
    // aligned -> green base (percent 0)
    assert_eq!(player_speed_color(0.0), Vec4::new(0.0, 0.5, 0.0, 1.0));
    // near 90deg -> cyan (percent > 0.95)
    assert_eq!(
      player_speed_color(half_pi * 0.98),
      Vec4::new(0.0, 1.0, 1.0, 1.0)
    );
  }
}
