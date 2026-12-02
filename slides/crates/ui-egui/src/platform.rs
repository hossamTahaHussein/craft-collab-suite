//! Entry-point choices are handed to the window together so construction installs a single host and runtime.

/// Everything an entry point chooses for its platform, handed to the app in one value.
pub struct Platform {
    /// The runtime installation specification.
    pub install: craft::ui::runtime::InstallSpec,
    /// The app host services.
    pub host: craft::host::Host,
    /// The settings store location.
    pub settings: craft::settings::Location,
    /// The operating system file intake.
    pub intake: Option<craft::platform::open::FileIntake>,
    /// The platform audio output.
    pub audio_out: Option<Box<dyn deckcraft_media::AudioOut>>,
    /// The automation control channel.
    pub control: Option<craft::automation::control::ControlChannel>,
    /// The platform window frame policy.
    pub frame: craft::window::policy::Frame,
    /// The entry point exit work, run once.
    pub at_exit: Option<Box<dyn FnOnce()>>,
}

impl Platform {
    /// A platform with no files, settings or windows of the computer's: scripted file picks, settings in memory and
    /// an in-memory clipboard. For tests and tools that run the app without a window of its own.
    pub fn headless() -> Platform {
        let host =
            craft::host::Host::builder(craft::host::AppInfo { id: "deckcraft", name: crate::flavor::app_name(), version: crate::flavor::version() })
                .files(std::sync::Arc::new(craft::host::ScriptedFiles::new()))
                .build();
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::MemoryClipboard::default());
        Platform {
            install: craft::ui::runtime::InstallSpec::new(Default::default(), std::sync::Arc::new(craft::window::system::SystemWindows))
                .app_id("deckcraft")
                .clipboard(clipboard),
            host,
            settings: craft::settings::Location::Memory,
            intake: None,
            audio_out: None,
            control: None,
            frame: craft::window::policy::Frame::Native,
            at_exit: None,
        }
    }
}
