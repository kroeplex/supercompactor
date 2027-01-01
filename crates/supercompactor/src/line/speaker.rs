//! Who or what a prompt is from.

use std::borrow::Cow;
use std::fmt;

use crate::json::Object;
use crate::json::Value;
use crate::line::text;

/// Who or what a prompt is from. Its text is the label that a printed prompt starts with.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Speaker {
    /// A person: `user`.
    User,

    /// Another session, by its name, or else its address, or neither: `peer NAME`.
    Peer(String),

    /// A compaction, which starts the context over with a summary: `compacted`.
    Compacted,

    /// Something else, by its kind, such as `scheduled` or `task-notification`.
    Other(String),
}

impl Speaker {
    /// Who a prompt is from, by the fields of its entry or, for one queued while a turn runs,
    /// of its attachment. `None` for text that the harness put there from nowhere.
    pub fn of(prompt: &Object<'_>) -> Option<Self> {
        let holds = |key| prompt.get(key).is_some_and(Value::is_truthy);
        let origin = prompt
            .get("origin")
            .and_then(Value::object)
            .unwrap_or_default();

        // Its origin's kind, or else its turn's, or else a queued command's mode, unless
        // that's `prompt`, which says nothing.
        let kind = origin
            .get("kind")
            .filter(|kind| kind.is_truthy())
            .or_else(|| prompt.get("turnOrigin").filter(|kind| kind.is_truthy()))
            .or_else(|| prompt.get("commandMode").filter(|mode| !mode.is("prompt")))
            .and_then(Value::text);

        match kind.as_deref() {
            _ if holds("isCompactSummary") => Some(Self::Compacted),
            Some("peer") => {
                let sender = [origin.get("name"), origin.get("from")]
                    .into_iter()
                    .filter_map(|sender| sender?.text())
                    .find(|sender| !sender.is_empty());

                Some(Self::Peer(sender.map(Cow::into_owned).unwrap_or_default()))
            }
            Some("user") => Some(Self::User),
            Some(kind) if kind != "human" => Some(Self::Other(kind.to_owned())),
            _ if holds("isMeta") => None,
            _ => Some(Self::User),
        }
    }

    /// Whether it's a person or another session, rather than something that runs by itself.
    pub fn is_attending(&self) -> bool {
        matches!(self, Self::User | Self::Peer(_))
    }
}

impl fmt::Display for Speaker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User => formatter.write_str("user"),
            Self::Peer(sender) => formatter.write_str(text::trim(&format!("peer {sender}"))),
            Self::Compacted => formatter.write_str("compacted"),
            Self::Other(kind) => formatter.write_str(kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker(json: &str) -> Option<Speaker> {
        Speaker::of(&Object::parse(json.as_bytes()).unwrap())
    }

    /// The label of whoever a prompt with these fields is from.
    fn label(json: &str) -> Option<String> {
        speaker(json).map(|speaker| speaker.to_string())
    }

    #[test]
    fn of_takes_a_person_by_default() {
        assert_eq!(speaker("{}"), Some(Speaker::User));
        assert_eq!(
            speaker(r#"{"origin": {"kind": "human"}, "isMeta": false}"#),
            Some(Speaker::User)
        );
        assert_eq!(speaker(r#"{"commandMode": "prompt"}"#), Some(Speaker::User));
    }

    #[test]
    fn of_prefers_the_origins_kind_then_the_turns_then_the_mode() {
        let all = r#"{"origin": {"kind": "coordinator"}, "turnOrigin": "scheduled", "commandMode": "task-notification"}"#;
        let turn = r#"{"origin": {"kind": ""}, "turnOrigin": "scheduled", "commandMode": "bash"}"#;
        let mode = r#"{"origin": "human", "turnOrigin": null, "commandMode": "task-notification"}"#;

        assert_eq!(label(all).unwrap(), "coordinator");
        assert_eq!(label(turn).unwrap(), "scheduled");
        assert_eq!(label(mode).unwrap(), "task-notification");
    }

    #[test]
    fn of_names_a_peer_or_else_gives_its_address() {
        let named = r#"{"origin": {"kind": "peer", "name": "release ", "from": "session_01"}}"#;
        let unnamed = r#"{"origin": {"kind": "peer", "name": "", "from": "session_01"}}"#;

        assert_eq!(label(named).unwrap(), "peer release");
        assert_eq!(label(unnamed).unwrap(), "peer session_01");
        assert_eq!(label(r#"{"turnOrigin": "peer"}"#).unwrap(), "peer");
    }

    #[test]
    fn of_gives_no_one_for_meta_text_unless_it_says_where_it_is_from() {
        assert_eq!(speaker(r#"{"isMeta": true}"#), None);
        assert_eq!(
            speaker(r#"{"isMeta": true, "origin": {"kind": "human"}}"#),
            None
        );
        assert_eq!(
            label(r#"{"isMeta": true, "turnOrigin": "scheduled"}"#).unwrap(),
            "scheduled"
        );
    }

    #[test]
    fn of_takes_the_kind_user_as_a_person_even_for_meta_text() {
        assert_eq!(
            speaker(r#"{"isMeta": true, "origin": {"kind": "user"}}"#),
            Some(Speaker::User)
        );
    }

    #[test]
    fn of_takes_a_compactions_summary_before_all_else() {
        let summary = r#"{"isCompactSummary": true, "isMeta": true, "turnOrigin": "peer"}"#;

        assert_eq!(speaker(summary), Some(Speaker::Compacted));
        assert_eq!(label(summary).unwrap(), "compacted");
    }

    #[test]
    fn is_attending_takes_people_and_sessions() {
        assert!(Speaker::User.is_attending());
        assert!(Speaker::Peer("release".to_owned()).is_attending());
        assert!(!Speaker::Compacted.is_attending());
        assert!(!Speaker::Other("scheduled".to_owned()).is_attending());
        assert!(!Speaker::Other("peerless".to_owned()).is_attending());
    }
}
