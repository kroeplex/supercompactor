//! `drive`, running on a session, with stand-ins for the programs it runs: a model whose
//! answers a test scripts, and a botwatch, which only some versions run.

use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use nix::sys::signal::Signal;

use crate::harness::Harness;
use crate::process;
use crate::process::Finished;
use crate::process::Running;
use crate::session::Session;
use crate::state::States;
use crate::store::Store;

/// The model call: it keeps what it's given in a directory for the call, then runs the
/// answer that the test wrote for it, or else returns no records.
const MODEL: &str = r#"
calls=$1
number=1
until mkdir "$calls/$number" 2> /dev/null; do number=$((number + 1)); done
call=$calls/$number
echo "$2" > "$call/instructions-path"
cp "$2" "$call/instructions"
cp "$3" "$call/schema"
cat > "$call/prompt-so-far"
mv "$call/prompt-so-far" "$call/prompt"
if [ -e "$calls/answer-$number" ]; then
  . "$calls/answer-$number"
else
  echo '{"records": []}'
fi
"#;

/// Stands in for botwatch: it prints an event once the transcript that the config names has
/// more turn ends and stopped replies than when the last run ended or, for the first run on
/// it, started. After a second without one, it ends with nothing printed, as botwatch does at
/// its quiet timeout.
const BOTWATCH: &str = r#"#!/bin/sh
shift
while [ $# -gt 0 ]; do
  case $1 in
    --config) config=$2 ;;
    --state) state=$2 ;;
  esac
  shift 2
done
count() { grep -c -e '"end_turn"' -e '"refusal"' -e '"model_refusal' "$transcript"; }
transcript=$(sed -n 's/^.*path: //p' "$config")
seen=$(grep -F "$transcript" "$state" 2> /dev/null | cut -d ' ' -f 1)
if [ -z "$seen" ]; then
  seen=$(count)
  echo "$seen $transcript" > "$state"
fi
echo >> "${0%/*}/waits"
tries=10
while [ "$tries" -gt 0 ]; do
  count=$(count)
  if [ "$count" -gt "$seen" ]; then
    echo "$count $transcript" > "$state"
    echo "{\"seq\": $count}"
    exit
  fi
  sleep 0.1
  tries=$((tries - 1))
done
"#;

/// How long `drive` gets to be waiting for the next turn.
const SETTLING: Duration = Duration::from_secs(2);

/// How long `drive` waits before it tries again.
pub const RETRY_DELAY: Duration = Duration::from_secs(1);

/// A subject, `alpha`, that `drive` summarizes: its store, its state directory and its
/// session, and the model that answers.
pub struct Driven<'a> {
    pub harness: &'a Harness,
    pub store: Store<'a>,
    pub states: States<'a>,
    pub session: Session<'a>,
}

impl<'a> Driven<'a> {
    /// The subject with the session `local_1`, whose transcript, `t1`, holds `entries`, and
    /// which has been read up to `cursor`.
    pub fn new(harness: &'a Harness, entries: &[serde_json::Value], cursor: Option<&str>) -> Self {
        let driven = Self {
            harness,
            store: Store::new(harness),
            states: States::new(harness),
            session: Session::with_transcript(harness, "local_1", "t1", entries),
        };
        driven.states.add_driven("alpha", "local_1");

        if let Some(cursor) = cursor {
            driven.states.write("alpha", "cursor", cursor);
        }

        harness.write("model", MODEL);
        process::write_program(&harness.path("botwatch"), BOTWATCH);
        std::fs::create_dir(harness.path("calls")).expect("making the calls' directory");

        driven
    }

    /// Starts `drive` with the stand-in for the model, and with `extra` arguments.
    pub fn start(&self, extra: &[&str]) -> Running {
        let path = |name: &str| self.harness.path(name).display().to_string();
        let call = format!(
            "sh {} {} {{instructions}} {{schema}}",
            path("model"),
            path("calls")
        );

        self.start_with_its_own_call(&[&["--call", &call], extra].concat())
    }

    /// Starts `drive` with the model call that it makes unless it's told another, and with `extra`
    /// arguments.
    pub fn start_with_its_own_call(&self, extra: &[&str]) -> Running {
        let path = |name: &str| self.harness.path(name).display().to_string();
        let states = path("states");
        let botwatch = path("botwatch");
        let delay = format!("{}s", RETRY_DELAY.as_secs());
        let arguments = [
            "claude-code",
            "drive",
            "--store",
            self.store.name(),
            "--states",
            &states,
            "--botwatch",
            &botwatch,
            "--rescan",
            "1s",
            "--retry-delay",
            &delay,
            "--max-retry-delay",
            &delay,
        ];

        self.harness.start(&[&arguments, extra].concat(), "")
    }

    /// Has the call `number`, counted from 1, run `script` as its answer.
    pub fn answer(&self, number: usize, script: &str) {
        self.harness
            .write(&format!("calls/answer-{number}"), script);
    }

    /// Has the call `number` return `records`.
    pub fn reply(&self, number: usize, records: &[serde_json::Value]) {
        let reply = serde_json::json!({"records": records});

        self.answer(number, &format!("cat << 'END'\n{reply}\nEND\n"));
    }

    /// An answer with no records, once there's a file `name` in the scratch directory. It gives up
    /// if that goes away, as it does when a test fails.
    pub fn answer_once(&self, name: &str) -> String {
        let path = self.harness.path(name);

        format!(
            "while [ -d \"$calls\" ] && [ ! -e '{}' ]; do sleep 0.1; done; \
             echo '{{\"records\": []}}'",
            path.display()
        )
    }

    /// The path of what the call `number` kept as `name`.
    pub fn call_path(&self, number: usize, name: &str) -> PathBuf {
        self.harness.path(&format!("calls/{number}/{name}"))
    }

    /// How long after the call before it the call `number` was made.
    #[track_caller]
    pub fn waited(&self, number: usize) -> Duration {
        let [before, called] = [number - 1, number].map(|number| {
            std::fs::metadata(self.call_path(number, "prompt"))
                .and_then(|metadata| metadata.modified())
                .expect("reading when a call was made")
        });

        called
            .duration_since(before)
            .expect("the calls were made in order")
    }

    /// The prompt of each call so far.
    pub fn prompts(&self) -> Vec<String> {
        (1..)
            .map_while(|number| std::fs::read_to_string(self.call_path(number, "prompt")).ok())
            .collect()
    }

    /// What `drive` logged of each call so far.
    pub fn usage(&self) -> Vec<serde_json::Value> {
        self.states
            .read("alpha", "usage.jsonl")
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("each line of usage.jsonl is JSON"))
            .collect()
    }

    /// Waits until the model has been called `count` times.
    #[track_caller]
    pub fn wait_for_calls(&self, count: usize) {
        process::wait_until(&format!("the model was called {count} times"), || {
            self.prompts().len() >= count
        });
    }

    /// Waits until `alpha`'s `name` holds `contents`, or isn't there.
    #[track_caller]
    pub fn wait_for(&self, name: &str, contents: Option<&str>) {
        process::wait_until(&format!("{name} held {contents:?}"), || {
            self.states.read("alpha", name).as_deref() == contents
        });
    }

    /// Waits until a `drive` that has just saved its cursor is waiting for the next turn. It
    /// is once it runs botwatch. Of a version that doesn't, nothing shows it, so that one gets
    /// some time.
    pub fn settle(&self) {
        let waits = || std::fs::read(self.harness.path("waits")).map_or(0, |waits| waits.len());
        let before = waits();

        // One that has run botwatch runs it again, however long that takes.
        let limit = if before > 0 {
            process::TIMEOUT
        } else {
            SETTLING
        };

        process::holds_by(Instant::now() + limit, || waits() > before);
    }

    /// Waits until `alpha` has the file `name`, and returns what it holds.
    #[track_caller]
    pub fn wait_for_file(&self, name: &str) -> String {
        process::wait_until(&format!("there was a {name}"), || {
            self.states
                .read("alpha", name)
                .is_some_and(|contents| !contents.is_empty())
        });

        self.states.read("alpha", name).unwrap_or_default()
    }
}

/// Stops `drive`, as the service that runs it does, and checks that it ends as it should,
/// with every program it started.
#[track_caller]
pub fn stop(drive: Running) -> Finished {
    drive.signal(Signal::SIGTERM);

    let finished = drive.wait();

    finished.assert_code(0);

    finished
}
