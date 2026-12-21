//! Decodes original game sounds, dumps WAVs (plus the raw SPS streams for reference tools) and
//! plays one through Bevy.
//!
//! Env: `CNC_DATA` (game Data dir), `CNC_AUDIO_OUT` (dump dir, default system temp),
//! `CNC_AUDIO_ALL=1` (decode every wave asset and print per-category stats).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use rts_proto::audio::{self, GameAudioPlugin, PcmAudio};
use rts_proto::fb::Archive;

const SAMPLES: &[&str] = &[
    "sound/vo/eng/waves/unit_responses/gla/gu_mediumcannontank/gu_mediumcannontank_select",
    "sound/vo/eng/waves/intel_responses/gla/gu_intel_lightreconvehicle_losses",
    "sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_wpnfire",
    "sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_explo",
    "sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_move_loop",
];

#[derive(Resource)]
struct Clip(Handle<PcmAudio>, Instant);

fn main() {
    let data_dir = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let out_dir = std::env::var_os("CNC_AUDIO_OUT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let archive = Archive::open(&data_dir).expect("open archive");

    let mut first = None;
    for name in SAMPLES {
        let clips = match audio::load_sound(&archive, name) {
            Ok(clips) => clips,
            Err(e) => {
                println!("{name}: {e:#}");
                continue;
            }
        };
        let base = name.rsplit('/').next().unwrap();
        for (i, clip) in clips.iter().enumerate() {
            println!(
                "{base}[{i}]: {} ch, {} Hz, {} frames ({:.3}s), loop {:?}",
                clip.channels,
                clip.sample_rate,
                clip.frames(),
                clip.duration().as_secs_f64(),
                clip.loop_start
            );
            std::fs::write(out_dir.join(format!("{base}_{i}.wav")), clip.to_wav()).unwrap();
        }
        first = first.or_else(|| clips.into_iter().next());
    }

    if std::env::var_os("CNC_AUDIO_ALL").is_some() {
        let mut stats: BTreeMap<String, (usize, usize, usize, f64)> = BTreeMap::new();
        let mut errors: BTreeMap<String, usize> = BTreeMap::new();
        let started = Instant::now();
        for name in audio::wave_asset_names(&archive) {
            let category = name.split('/').take(3).collect::<Vec<_>>().join("/");
            let entry = stats.entry(category).or_default();
            match audio::load_sound(&archive, &name) {
                Ok(clips) => {
                    entry.0 += 1;
                    entry.2 += clips.len();
                    entry.3 += clips.iter().map(|c| c.duration().as_secs_f64()).sum::<f64>();
                }
                Err(e) => {
                    entry.1 += 1;
                    *errors.entry(format!("{:#}", e.root_cause())).or_default() += 1;
                }
            }
        }
        println!("category: assets ok / failed, clips, total seconds ({:.1}s)", started.elapsed().as_secs_f64());
        for (k, (ok, failed, clips, secs)) in stats {
            println!("  {k}: {ok} / {failed}, {clips}, {secs:.0}s");
        }
        println!("failure causes: {errors:?}");
    }

    // CNC_AUDIO_REF=<dir>: decode every `<name>.sps` there and compare with vgmstream's `<name>.wav`.
    if let Some(dir) = std::env::var_os("CNC_AUDIO_REF").map(PathBuf::from) {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "sps") {
                continue;
            }
            let Ok(reference) = std::fs::read(path.with_extension("wav")) else { continue };
            let (clip, _) = audio::decode_sps(&std::fs::read(&path).unwrap()).expect("decode");
            let data_at = reference.windows(4).position(|w| w == b"data").expect("data chunk") + 8;
            let expected: Vec<i16> = reference[data_at..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let mismatches = clip.samples.iter().zip(&expected).filter(|(a, b)| a != b).count();
            println!(
                "{}: {} ch, {} samples vs reference {}, mismatching samples {mismatches}",
                path.file_name().unwrap().to_string_lossy(),
                clip.channels,
                clip.samples.len(),
                expected.len()
            );
        }
    }

    let clip = first.expect("at least one clip");
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(GameAudioPlugin)
        .insert_resource(ClearColor(Color::BLACK))
        .add_systems(Startup, move |mut commands: Commands, mut assets: ResMut<Assets<PcmAudio>>| {
            let handle = assets.add(clip.to_audio());
            commands.spawn(AudioPlayer::<PcmAudio>(handle.clone()));
            commands.insert_resource(Clip(handle, Instant::now()));
        })
        .add_systems(Update, exit_after_clip)
        .run();
}

fn exit_after_clip(clip: Res<Clip>, sinks: Query<&AudioSink>, mut exit: MessageWriter<AppExit>, mut reported: Local<bool>) {
    if !*reported && !sinks.is_empty() {
        println!("playing {:?} through Bevy", clip.0.id());
        *reported = true;
    }
    if clip.1.elapsed() > Duration::from_secs(3) {
        println!("sink created: {}", *reported);
        exit.write(AppExit::Success);
    }
}
