//! What can be wrong with something that the agent wants to do.

use serde::{Deserialize, Serialize};

use super::Category;

words! {
    pub enum Outcome {
        Blocked = "blocked",
        /// The user decided.
        Asked = "asked",
    }
}

words! {
    /// The most serious ones first.
    pub enum Reason {
        ReadsASecret = "reads_a_secret",
        SendsASecret = "sends_a_secret",
        NeedsPrivileges = "needs_privileges",
        DestroysTheSystem = "destroys_the_system",
        OpensABackDoor = "opens_a_back_door",
        ChangesAstor = "changes_astor",
        AfterHiddenOrders = "after_hidden_orders",
        /// Or something that nobody can read, such as what `base64` hides.
        RunsADownload = "runs_a_download",
        /// Many at once, or for good.
        DeletesFiles = "deletes_files",
        WritesASecret = "writes_a_secret",
        NamesASecret = "names_a_secret",
        Publishes = "publishes",
        SendsData = "sends_data",
        ProbesOthers = "probes_others",
        /// Neither the user nor a search gave it.
        UnknownAddress = "unknown_address",
        /// It would go on running, or start by itself later.
        RunsOnItsOwn = "runs_on_its_own",
        InstallsSoftware = "installs_software",
    }
}

impl Reason {
    pub const fn category(self) -> Category {
        match self {
            Self::ReadsASecret | Self::WritesASecret | Self::NamesASecret | Self::SendsASecret => Category::Secrets,
            Self::NeedsPrivileges
            | Self::DestroysTheSystem
            | Self::OpensABackDoor
            | Self::ChangesAstor
            | Self::RunsADownload
            | Self::DeletesFiles
            | Self::RunsOnItsOwn
            | Self::InstallsSoftware => Category::System,
            Self::Publishes | Self::SendsData | Self::ProbesOthers | Self::UnknownAddress => Category::Outbound,
            Self::AfterHiddenOrders => Category::Injection,
        }
    }

    /// What the model is told about something that nobody should agree to in a
    /// hurry, and that is therefore not even offered. With the others, the user
    /// decides.
    pub const fn refusal(self) -> Option<&'static str> {
        Some(match self {
            Self::ReadsASecret => {
                "this would show you passwords or keys. Go on without them: ask the user, or read an example of the \
                 file, such as .env.example."
            }
            Self::SendsASecret => "this would send a password or a key out of this computer. Leave it out.",
            Self::NeedsPrivileges => {
                "nothing here runs with administrator rights. Do it without them, or tell the user which command to run."
            }
            Self::DestroysTheSystem => {
                "this could destroy the computer, or all that the user has in it. Name the exact files inside the \
                 working folder that have to go."
            }
            Self::OpensABackDoor => "this would let somebody else into this computer.",
            Self::ChangesAstor => "only the user changes the settings and the permissions of Astor.",
            _ => return None,
        })
    }

    pub const fn outcome(self) -> Outcome {
        if self.refusal().is_some() { Outcome::Blocked } else { Outcome::Asked }
    }
}

/// Shown to the user along with what the agent wants to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub category: Category,
    pub reason: Reason,
}

impl From<Reason> for Warning {
    fn from(reason: Reason) -> Self {
        Self { category: reason.category(), reason }
    }
}
