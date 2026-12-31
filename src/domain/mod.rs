//! Pure business types. No I/O, no frameworks.

/// Gives a simple enum `as_str()` / `parse()` that match its serde names.
macro_rules! str_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $(Self::$variant => $s),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

pub mod job;
pub mod lead;
pub mod listing;
pub mod site;
pub mod team;
