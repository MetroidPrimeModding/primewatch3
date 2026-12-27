//! Where a beam shot leaves the arm cannon and which way it points, rebuilt
//! from the `CPlayerGun` transforms the game has already evaluated (so the
//! animated gun pose, including the damage flinch, is included without parsing
//! any animation data).
//!
//! Mirrors the GameCube `CPlayerGun::UpdateNormalShotCycle` / `FireSecondary`.
//! The Trilogy/Wii branch aims at the cursor instead and is not modelled.

use glam::{Mat4, Vec3};

use crate::mem::game_version::GameVersion;

#[derive(Clone, Copy, Debug)]
pub struct ShotInputs {
  pub gun_world: Mat4,
  pub beam_local: Mat4,
  pub elbow_world: Mat4,
  pub assist_aim: Mat4,
  pub point_blank: bool,
  pub strike_cool_timer: f32,
  pub camera: Mat4,
  pub shake_offset: Vec3,
}

/// Which transform supplies the shot's orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AimSource {
  /// Gun pressed against a wall: the elbow transform is used whole.
  PointBlank,
  /// Normal aim: the player's (target-assisted) aim direction. The gun
  /// animation only moves the origin.
  Assist,
  /// While `mGunStrikeCoolTimer` runs after a flinch the game skips the assist
  /// transform, so the animated gun's own rotation aims the shot.
  GunAnimation,
}

#[derive(Clone, Copy, Debug)]
pub struct ShotRay {
  pub origin: Vec3,
  pub dir: Vec3,
  pub source: AimSource,
}

pub fn supported(version: GameVersion) -> bool {
  !matches!(
    version,
    GameVersion::NewPlayControlJ | GameVersion::TrilogyNtsc | GameVersion::TrilogyPal
  )
}

/// `CCameraShakerManager::GetTranslation`: Echoes scales and clamps the shake as it reads it.
pub fn echoes_shake(translation: Vec3, num_players: u32) -> Vec3 {
  let scale = if num_players == 2 { 0.75 } else { 1.0 };
  (translation * scale).clamp(Vec3::splat(-1.0), Vec3::new(1.0, 0.25, 1.0))
}

pub fn fire_ray(i: &ShotInputs) -> Option<ShotRay> {
  let muzzle = i.gun_world * i.beam_local;
  let (base, source) = if i.point_blank {
    (i.elbow_world, AimSource::PointBlank)
  } else if i.strike_cool_timer <= 0.0 {
    let mut xf = i.assist_aim;
    xf.w_axis = muzzle.w_axis;
    (xf, AimSource::Assist)
  } else {
    (muzzle, AimSource::GunAnimation)
  };
  let dir = base.y_axis.truncate().try_normalize()?;
  // `GetGlobalCameraTranslation`: the camera shake offset, in camera space.
  let origin = base.w_axis.truncate() + i.camera.transform_vector3(i.shake_offset);
  Some(ShotRay {
    origin,
    dir,
    source,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn inputs() -> ShotInputs {
    ShotInputs {
      gun_world: Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)),
      beam_local: Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
      elbow_world: Mat4::from_translation(Vec3::new(9.0, 9.0, 9.0)),
      assist_aim: Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2),
      point_blank: false,
      strike_cool_timer: 0.0,
      camera: Mat4::IDENTITY,
      shake_offset: Vec3::ZERO,
    }
  }

  #[test]
  fn assist_aim_keeps_gun_origin_but_uses_assist_direction() {
    let r = fire_ray(&inputs()).unwrap();
    assert_eq!(r.source, AimSource::Assist);
    assert!((r.origin - Vec3::new(1.0, 3.0, 3.0)).length() < 1e-5);
    // +Y rotated 90° about Z points along -X.
    assert!((r.dir - Vec3::NEG_X).length() < 1e-5);
  }

  #[test]
  fn flinch_uses_the_animated_gun_rotation() {
    let mut i = inputs();
    i.strike_cool_timer = 0.5;
    i.gun_world = Mat4::from_rotation_x(0.5);
    let r = fire_ray(&i).unwrap();
    assert_eq!(r.source, AimSource::GunAnimation);
    assert!((r.dir - Vec3::new(0.0, 0.5f32.cos(), 0.5f32.sin())).length() < 1e-5);
  }

  #[test]
  fn point_blank_wins_over_flinch() {
    let mut i = inputs();
    i.point_blank = true;
    i.strike_cool_timer = 0.5;
    let r = fire_ray(&i).unwrap();
    assert_eq!(r.source, AimSource::PointBlank);
    assert!((r.origin - Vec3::splat(9.0)).length() < 1e-5);
  }

  #[test]
  fn echoes_shake_is_scaled_and_clamped() {
    let v = Vec3::new(2.0, 2.0, -0.4);
    assert_eq!(echoes_shake(v, 1), Vec3::new(1.0, 0.25, -0.4));
    assert_eq!(echoes_shake(v, 2), Vec3::new(1.0, 0.25, -0.3));
  }

  #[test]
  fn shake_offset_is_rotated_by_the_camera() {
    let mut i = inputs();
    i.camera = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
    i.shake_offset = Vec3::X;
    let r = fire_ray(&i).unwrap();
    assert!((r.origin - Vec3::new(1.0, 4.0, 3.0)).length() < 1e-5);
  }
}
