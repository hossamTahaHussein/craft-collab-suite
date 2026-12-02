/// The browser-owned connection to the presenter window.
#[derive(Default)]
pub struct Services {
    /// Presenter popup link; absent on native hosts.
    pub presenter: Option<Box<dyn craft::web_host::link::WindowLink>>,
    /// The Assistant's transport to ChatGPT or Claude: the browser's (the web app sets it), else
    /// none and no Assistant.
    pub assistant: Option<Box<craft_assistant::Http>>,
}
