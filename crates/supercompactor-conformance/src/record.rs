//! Made-up records, as a summarizer writes them.

/// `value` with each of `fields` set, a null one being left out.
pub fn with(mut value: serde_json::Value, fields: &serde_json::Value) -> serde_json::Value {
    let entries = value.as_object_mut().expect("a record is an object");

    for (name, field) in fields.as_object().expect("the fields are an object") {
        if field.is_null() {
            entries.shift_remove(name);
        } else {
            entries.insert(name.to_owned(), field.clone());
        }
    }

    value
}

/// A summary of `alpha`'s, with each of `fields` set, a null one being left out.
pub fn record(fields: &serde_json::Value) -> serde_json::Value {
    with(
        serde_json::json!({
            "time": "2026-12-01T12:00:00Z",
            "subject": "alpha",
            "type": "summary",
            "topic": "release_notes",
            "title": "Write the release notes",
            "text": "Drafted the notes.",
            "audience": "team",
        }),
        fields,
    )
}

/// `records` as JSON lines.
pub fn lines(records: &[serde_json::Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}
