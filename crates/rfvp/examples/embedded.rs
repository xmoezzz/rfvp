// Drive a local HCB using a separate save directory and a host font.
// This example handles PCM and WAV. A player supplies its own Vorbis decoder.
use rfvp::host_api::{
    std_fs::{StdDir, StdFile},
    *,
};
use rfvp::{RfvpBootConfig, RfvpCore};
use std::{path::PathBuf, sync::Arc};

pub(crate) struct Files {
    pub(crate) root: PathBuf,
    pub(crate) saves: PathBuf,
    pub(crate) font: PathBuf,
}
impl RfvpFileSystem for Files {
    type File = StdFile;
    fn open(&mut self, name: &str) -> RfvpResult<Self::File> {
        let path = if name == "default.ttf" {
            self.font.clone()
        } else {
            self.root.join(name)
        };
        std::fs::File::open(path)
            .map(StdFile)
            .map_err(|_| RfvpError::NotFound)
    }
    fn metadata(&mut self, name: &str) -> RfvpResult<RfvpFileInfo> {
        self.open(name)?.len().map(RfvpFileInfo::file)
    }
    fn game_files(&mut self) -> Option<Arc<dyn RfvpStorage>> {
        Some(Arc::new(StdDir::new(&self.root)))
    }
    fn storage(&mut self) -> Option<Arc<dyn RfvpStorage>> {
        Some(Arc::new(StdDir::new(&self.saves)))
    }
    fn enumerate_by_extension(
        &mut self,
        root: &str,
        ext: &str,
        visit: &mut dyn FnMut(&str, RfvpFileInfo) -> RfvpResult<()>,
    ) -> RfvpResult<()> {
        let dir = self.root.join(root);
        for entry in std::fs::read_dir(dir).map_err(|_| RfvpError::Io)? {
            let entry = entry.map_err(|_| RfvpError::Io)?;
            if entry
                .path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                let name = entry.file_name().to_string_lossy().into_owned();
                visit(&name, self.metadata(&name)?)?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Clock(pub(crate) u64);
impl RfvpClock for Clock {
    fn ticks_us(&mut self) -> u64 {
        self.0
    }
}

pub(crate) struct PcmOnly;
impl SoftAudioVorbis for PcmOnly {
    type Decoder = ();
    fn open(&mut self, _: &[u8]) -> RfvpResult<((), AudioStreamDesc)> {
        Err(RfvpError::Unsupported)
    }
    fn decode_interleaved_i16(&mut self, _: &mut (), _: &mut [i16]) -> RfvpResult<usize> {
        Err(RfvpError::Unsupported)
    }
    fn seek_start(&mut self, _: &mut ()) -> RfvpResult<()> {
        Err(RfvpError::Unsupported)
    }
    fn close(&mut self, _: ()) {}
}

pub(crate) struct Host {
    pub(crate) files: Files,
    pub(crate) clock: Clock,
    pub(crate) audio: SoftAudioMixer<PcmOnly>,
    pub(crate) raster: SoftRaster,
}
impl RfvpHost for Host {
    type FileSystem = Files;
    type Renderer = SoftRaster;
    type Clock = Clock;
    type Audio = SoftAudioMixer<PcmOnly>;
    fn fs(&mut self) -> &mut Files {
        &mut self.files
    }
    fn renderer(&mut self) -> &mut SoftRaster {
        &mut self.raster
    }
    fn clock(&mut self) -> &mut Clock {
        &mut self.clock
    }
    fn audio(&mut self) -> &mut Self::Audio {
        &mut self.audio
    }
    fn log(&mut self, level: RfvpLogLevel, message: &str) {
        eprintln!("{level:?} {message}");
    }
}

pub(crate) fn run(files: Files) -> RfvpResult<()> {
    let mut host = Host {
        files,
        clock: Clock(0),
        raster: SoftRaster::new(800, 600),
        audio: SoftAudioMixer::new(PcmOnly, Default::default()),
    };
    let mut core = RfvpCore::new(Default::default());
    core.boot(&mut host, RfvpBootConfig::default())
        .map_err(|error| {
            eprintln!("{:?}", core.last_error_detail());
            error
        })?;
    core.push_event(RfvpEvent::FocusGained)?;
    let tick = core.tick(&mut host)?;
    let mut pcm = vec![0; host.audio.config().mix_frames * 2];
    host.audio.mix_next(&mut pcm)?;
    println!(
        "Frame {}, {} pixels, {} stereo pairs",
        tick.frame_index,
        host.raster.frame().len(),
        pcm.len() / 2
    );
    core.shutdown(&mut host)
}

fn main() -> RfvpResult<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    run(Files {
        root: args.next().expect("game directory"),
        saves: args.next().expect("save directory"),
        font: args.next().expect("font path"),
    })
}
