use crate::skills_section::{mycoder_skill_action, MycoderSkillAction};

#[test]
fn mycoder_skill_row_offers_update_before_install() {
    use agent_skills::StubState::{Current, Foreign, Missing, Outdated};
    // If any old version exists, show "Update available" (the same button also installs into
    // locations that lack it).
    assert_eq!(
        mycoder_skill_action(&[Current, Outdated]),
        MycoderSkillAction::Update
    );
    assert_eq!(
        mycoder_skill_action(&[Outdated, Missing]),
        MycoderSkillAction::Update
    );
    assert_eq!(
        mycoder_skill_action(&[Missing, Current]),
        MycoderSkillAction::Install
    );
    assert_eq!(
        mycoder_skill_action(&[Current, Current]),
        MycoderSkillAction::Installed
    );
    // A human-written SKILL.md is never overwritten from settings (only a note is shown).
    assert_eq!(
        mycoder_skill_action(&[Foreign]),
        MycoderSkillAction::Nothing
    );
    assert_eq!(
        mycoder_skill_action(&[Current, Foreign]),
        MycoderSkillAction::Nothing
    );
    assert_eq!(mycoder_skill_action(&[]), MycoderSkillAction::Nothing);
}
