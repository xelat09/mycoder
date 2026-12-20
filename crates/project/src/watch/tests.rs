use super::*;

#[test]
fn watch_events_drop_non_mutating_access_but_keep_changes() {
    use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, ModifyKind};

    assert!(!is_watch_event_relevant(&notify::EventKind::Access(
        AccessKind::Open(AccessMode::Any)
    )));
    assert!(!is_watch_event_relevant(&notify::EventKind::Access(
        AccessKind::Read
    )));
    assert!(!is_watch_event_relevant(&notify::EventKind::Access(
        AccessKind::Close(AccessMode::Write)
    )));
    assert!(is_watch_event_relevant(&notify::EventKind::Create(
        CreateKind::Any
    )));
    assert!(is_watch_event_relevant(&notify::EventKind::Modify(
        ModifyKind::Data(DataChange::Any)
    )));
    assert!(is_watch_event_relevant(&notify::EventKind::Remove(
        notify::event::RemoveKind::File
    )));
}
