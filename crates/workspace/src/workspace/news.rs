//! One row of the Fleet news feed.

use crate::workspace::*;

/// One news row (format of the mock `fleet-dashboard.html` bottom strip): time + attribution chip + **bold name** + event text.
#[derive(Clone)]
pub(crate) struct NewsItem {
    pub at_ms: i64,
    /// Attribution chip color (thread color / TaskSpace color). **Color identifies, shape types** (Captain uses a round chip).
    pub color: Hsla,
    /// Bold part (task name / thread name / "Captain").
    pub title: SharedString,
    pub text: SharedString,
    pub kind: NewsKind,
    /// Which Task the event belongs to (click to go there, O13). None for Captain's directives (click goes to Captain).
    pub space: Option<SpaceId>,
}

/// News event kind (same vocabulary as task_events' kind; Captain's directives use the same log).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum NewsKind {
    PhaseChange,
    Permission,
    Digest,
    Integration,
    /// Captain's directive (round chip, FLEET §5.6).
    Captain,
    HumanSend,
}
