#![cfg(feature = "host-session")]
#[path = "../examples/embedded.rs"]
mod example;
use example::*;
use rfvp::{host_api::*, RfvpCore};
use std::path::PathBuf;

#[test]
fn native_global_save_survives_shutdown_and_reopen() {
    let root = std::env::temp_dir().join(format!("rfvp-session-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let saves = root.join("user");
    // InitStack(0,0), Ret, then the descriptor and an empty syscall table.
    let code = [
        8, 0, 0, 0, 1, 0, 0, 4, 4, 0, 0, 0, 2, 0, 1, 0, 0, 0, 2, b'A', 0, 0, 0, 0, 0,
    ];
    std::fs::write(root.join("example.hcb"), code).unwrap();
    let files = || Files {
        root: root.clone(),
        saves: saves.clone(),
        font: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/subsystem/resources/fonts/MSGOTHIC.TTF"),
    };
    run(files()).unwrap();
    let global = saves.join("save/rfvp_global.bin");
    let before = std::fs::read(&global).unwrap();
    assert!(!before.is_empty());
    run(files()).unwrap();
    assert_eq!(std::fs::read(global).unwrap(), before);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn core_clock_pause_and_pcm_are_session_local() {
    let mut a = RfvpCore::new(Default::default());
    let mut b = RfvpCore::new(Default::default());
    let mut host = Host {
        files: Files {
            root: Default::default(),
            saves: Default::default(),
            font: Default::default(),
        },
        clock: Clock(0),
        raster: SoftRaster::new(320, 240),
        audio: SoftAudioMixer::new(PcmOnly, Default::default()),
    };
    a.tick(&mut host).unwrap();
    host.clock.0 = 16000;
    a.push_event(RfvpEvent::FocusGained).unwrap();
    let tick = a.tick(&mut host).unwrap();
    assert_eq!((tick.elapsed_us, tick.consumed_events), (16000, 1));
    assert_eq!(b.tick(&mut host).unwrap().elapsed_us, 0);
    a.resume_clock();
    host.clock.0 = 65000;
    assert_eq!(a.tick(&mut host).unwrap().elapsed_us, 0);
    let id = AudioStreamId::se(0);
    let audio = &mut host.audio;
    RfvpAudio::create_stream(
        audio,
        id,
        AudioStreamDesc {
            sample_rate: 48000,
            channels: 2,
            sample_format: AudioSampleFormat::I16,
        },
    )
    .unwrap();
    RfvpAudio::submit_i16(audio, id, &[1000, -1000, 1000, -1000]).unwrap();
    RfvpAudio::play(audio, id, Default::default(), 0).unwrap();
    let mut out = vec![0; audio.config().mix_frames * 2];
    audio.mix_next(&mut out).unwrap();
    assert!(out[0] > 0 && out[1] < 0);
    let before = a.frame_index();
    a.shutdown(&mut host).unwrap();
    assert_eq!(a.frame_index(), before);
    assert!(a.quit_requested());
}
