//! The conformance vectors of an answer to a page's events request (`vectors/09-answers.json`):
//! each is written as the file has it, read back as it says, and read the same a byte at a time.

use rweb_view::guest::GuestError;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord};
use serde_json::Value as Json;

fn vectors() -> Json {
    serde_json::from_str(include_str!("../vectors/09-answers.json")).expect("the vectors are JSON")
}

fn unhex(v: &Json) -> Vec<u8> {
    let s = v.as_str().expect("hex");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn records(v: &Json) -> Vec<AnswerRecord> {
    let mut out: Vec<AnswerRecord> = v["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .map(|o| AnswerRecord::Output(unhex(o)))
        .collect();
    if v["watching"].as_bool() == Some(true) {
        out.push(AnswerRecord::Watching);
    }
    out.push(match &v["end"] {
        Json::String(s) if s == "quiet" => AnswerRecord::End { busy: false },
        Json::String(s) if s == "busy" => AnswerRecord::End { busy: true },
        end => AnswerRecord::Ended {
            kind: u32::try_from(end["kind"].as_u64().expect("a kind")).expect("a kind"),
            message: end["message"].as_str().expect("a message").to_owned(),
        },
    });
    out
}

/// What a client reads of `bytes`, given to it in parts of `size`: the records of a whole
/// answer, `None` when it is not one yet.
fn read(bytes: &[u8], size: usize) -> Result<Option<Vec<AnswerRecord>>, GuestError> {
    let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
    let mut out = Vec::new();
    for part in bytes.chunks(size) {
        reader.feed(part)?;
        while let Some(record) = reader.next_record()? {
            out.push(record);
        }
    }
    Ok(reader.is_over().then_some(out))
}

#[test]
fn every_answer_is_written_and_read_as_the_vectors_say() {
    for v in vectors()["answers"].as_array().expect("answers") {
        let (name, bytes, records) = (&v["name"], unhex(&v["bytes"]), records(v));
        for size in [bytes.len(), 1] {
            assert_eq!(
                read(&bytes, size).as_ref(),
                Ok(&Some(records.clone())),
                "{name}"
            );
        }
        if v.get("skipped").is_none() {
            let mut out = Vec::new();
            for r in &records {
                r.encode(&mut out);
            }
            assert_eq!(out, bytes, "{name}");
        }
    }
}

#[test]
fn what_is_no_answer_is_never_taken_as_one() {
    for v in vectors()["refused"].as_array().expect("refused") {
        let bytes = unhex(&v["bytes"]);
        for size in [bytes.len(), 1] {
            let read = read(&bytes, size);
            assert!(!matches!(read, Ok(Some(_))), "{}: {read:?}", v["name"]);
        }
    }
}
