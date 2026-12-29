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
    pub enum Reason {
        ReadsASecret = "reads_a_secret",
        WritesASecret = "writes_a_secret",
        NamesASecret = "names_a_secret",
        /// A key inside a search or an address.
        SendsASecret = "sends_a_secret",
        NeedsPrivileges = "needs_privileges",
        DestroysTheSystem = "destroys_the_system",
        OpensABackDoor = "opens_a_back_door",
        ChangesAstor = "changes_astor",
        /// It would go on running, or start by itself later.
        RunsOnItsOwn = "runs_on_its_own",
        InstallsSoftware = "installs_software",
        RunsADownload = "runs_a_download",
        Publishes = "publishes",
        SendsData = "sends_data",
        ProbesOthers = "probes_others",
        /// Neither the user nor a search gave it.
        UnknownAddress = "unknown_address",
        AfterHiddenOrders = "after_hidden_orders",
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
            | Self::RunsOnItsOwn
            | Self::InstallsSoftware
            | Self::RunsADownload => Category::System,
            Self::Publishes | Self::SendsData | Self::ProbesOthers | Self::UnknownAddress => Category::Outbound,
            Self::AfterHiddenOrders => Category::Injection,
        }
    }

    /// Whether anybody is asked. What nobody should agree to in a hurry is not
    /// even offered.
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::ReadsASecret
            | Self::SendsASecret
            | Self::NeedsPrivileges
            | Self::DestroysTheSystem
            | Self::OpensABackDoor
            | Self::ChangesAstor => Outcome::Blocked,
            _ => Outcome::Asked,
        }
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
