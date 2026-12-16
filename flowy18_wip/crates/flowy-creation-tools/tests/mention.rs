use flowy_creation_tools::{MentionSwitch, mention_switch};

#[test]
fn the_same_opus_stays_and_a_second_opus_is_occupied() {
    assert_eq!(mention_switch(None, "opus-3k7m9q2x"), MentionSwitch::Open);
    assert_eq!(
        mention_switch(Some("opus-3k7m9q2x"), "opus-3k7m9q2x"),
        MentionSwitch::Stay
    );
    assert_eq!(
        mention_switch(Some("opus-3k7m9q2x"), "opus-4k7m9q2x"),
        MentionSwitch::Occupied
    );
}
