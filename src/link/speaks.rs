//! Which versions fit together, part 4 of docs/mac-agreement.md: between two Macs, and between two programs of one Mac.
//!
//! The launcher takes this file in, so it needs nothing but serde.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The longest hello.
pub const HELLO: usize = 16 << 10;

/// Which versions of the agreement between Macs a Millryte can follow: `link` is the newest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Speaks {
    // Missing is 0, and 0 fits nobody.
    #[serde(default)]
    pub link: u32,
    #[serde(default)]
    pub oldest: u32,
}

pub const SPEAKS: Speaks = Speaks { link: 1, oldest: 1 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Both use this one.
    Fits(u32),
    UpdateThis,
    UpdateOther,
    /// What the other one said makes no sense, so nobody knows which one is too old.
    Unknown,
}

/// The one rule, for joining and for the link, on both Macs.
pub fn fits(mine: Speaks, theirs: Speaks) -> Fit {
    if theirs.oldest == 0 || theirs.oldest > theirs.link {
        Fit::Unknown
    } else if mine.link < theirs.oldest {
        Fit::UpdateThis
    } else if theirs.link < mine.oldest {
        Fit::UpdateOther
    } else {
        Fit::Fits(mine.link.min(theirs.link))
    }
}

/// Between which two Macs something is said, by their ids. **Both count**: a Mac that has joined again with a new key is another one to the
/// Mac with the records, which then does not know the numbers from before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Between {
    /// The one that has joined.
    pub this: String,
    pub records: String,
}

/// The first line on an approved connection, in both directions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    #[serde(flatten)]
    pub speaks: Speaks,
    pub millryte: String,
    /// For messages to people, and never for a decision.
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    /// Only from the Mac with the records: its name on the network now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}
