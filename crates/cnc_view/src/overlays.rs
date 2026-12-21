//! Rings drawn over units for what the rules say about them: status effects from powers, and
//! structures switched off by low power.

use bevy::prelude::*;

use super::ViewStep;
use super::power::Unpowered;
use super::powers::data::StatusEffect;
use super::status::Status;
use super::units::Unit;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (draw_status, mark_unpowered).in_set(ViewStep::Presentation));
}

/// A ring under each affected unit, coloured by its most important effect.
fn draw_status(mut gizmos: Gizmos, q: Query<(&Transform, &Unit, &Status)>) {
    let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    for (tf, unit, status) in &q {
        let Some((effect, _)) = status.effects.first() else {
            continue;
        };
        let color = match effect {
            StatusEffect::Disable => Color::srgb(0.3, 0.8, 1.0),
            StatusEffect::AttackLock | StatusEffect::Blind(_) => Color::srgb(0.9, 0.9, 0.3),
            StatusEffect::Burn(_) => Color::srgb(1.0, 0.45, 0.1),
            StatusEffect::Cloak => Color::srgba(0.7, 0.5, 1.0, 0.7),
            StatusEffect::Regen(_) | StatusEffect::DamageMult(_) | StatusEffect::ArmorMult(_) | StatusEffect::SpeedMult(_) => {
                Color::srgb(0.3, 1.0, 0.5)
            }
        };
        gizmos.circle(Isometry3d::new(tf.translation + Vec3::Y * 0.6, flat), unit.radius.to_f32() + 2.0, color);
    }
}

/// A blinking red ring over each switched-off structure.
fn mark_unpowered(time: Res<Time>, mut gizmos: Gizmos, structures: Query<(&Transform, &Unit, &Visibility), With<Unpowered>>) {
    if time.elapsed_secs().fract() < 0.35 {
        return;
    }
    let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    for (tf, unit, visibility) in &structures {
        if *visibility == Visibility::Hidden {
            continue;
        }
        let top = tf.translation + Vec3::Y * (unit.height.to_f32() + 4.0);
        gizmos.circle(Isometry3d::new(top, flat), 2.5, Color::srgb(1.0, 0.15, 0.1));
        gizmos.line(top + Vec3::new(-1.8, 0.0, -1.8), top + Vec3::new(1.8, 0.0, 1.8), Color::srgb(1.0, 0.15, 0.1));
    }
}
