//! Readers and writers for GTA V file formats. No graphics, no OS dependencies,
//! so the same code runs in the desktop app, the command line and the browser.

pub mod bounds;
pub mod crypto;
pub mod drawable;
pub mod gamedir;
pub mod hash;
pub mod map;
pub mod mapedit;
pub mod meta;
pub mod mlo;
pub mod meta_write;
pub mod resource;
pub mod rpf;
pub mod texture;
pub mod txdparents;
pub mod world;

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// The file ended, or a pointer led outside it.
    OutOfBounds(&'static str),
    /// The file isn't what it was opened as.
    Format(String),
    /// A real format that isn't supported yet.
    Unsupported(String),
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::OutOfBounds(w) => write!(f, "file is damaged or cut short (reading {w})"),
            Error::Format(s) => write!(f, "{s}"),
            Error::Unsupported(s) => write!(f, "not supported yet: {s}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
