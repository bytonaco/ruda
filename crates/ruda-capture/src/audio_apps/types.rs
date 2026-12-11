/// One running process, as a platform enumerator sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// The parent process (Windows groups by tree).
    pub parent: Option<u32>,
    /// The process macOS holds responsible for this one.
    pub responsible: Option<u32>,
    /// The executable's full path.
    pub path: String,
    /// The app bundle's ID (macOS).
    pub bundle_id: Option<String>,
    /// What the user calls the app.
    pub name: String,
    pub has_window: bool,
    /// Sends sound to an output now.
    pub playing: bool,
}

/// How a platform folds helper processes into their app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    /// macOS: by responsible PID, keyed by bundle ID.
    Responsible,
    /// Windows: by process-tree root, keyed by exe path.
    ProcessTree,
}

/// What identifies an app across launches: its bundle ID on macOS, its
/// exe path (lowercase) on Windows.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppKey(pub String);

/// One app with its helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub key: AppKey,
    pub name: String,
    /// The app's processes, helpers included, sorted.
    pub pids: Vec<u32>,
    /// The roots of its process trees (one per running instance), sorted.
    pub roots: Vec<u32>,
    pub has_window: bool,
    pub playing: bool,
}
