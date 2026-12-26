//! How a conversation stands, in the browser's own words: what is said beside its document and never in it,
//! where it could be taken, and copied, for words of the service.
//!
//! The words are chosen by the kind of what happened alone. What the service or the system said of an error
//! is not in them: that is for the developer tools ([`crate::devtools::Snapshot::error`]).

use std::time::Duration;

use rweb_runtime::transport::FetchErrorKind;

use super::{AiConversation, AiError, AiExchange, AiTurn, AskRefused, Ending};
use crate::providers::{AiService, NoKey};

/// How long the first word of an answer may take before it is said how long that has been.
const LONG_WAIT: Duration = Duration::from_secs(5);

/// How a conversation stands ([`AiConversation::standing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// There is nothing to say: nothing was asked yet, or the last answer is there, whole.
    Settled,
    /// The service was asked, and has not said a word yet.
    Waiting,
    /// It is answering.
    Answering,
    /// The user stopped the answer.
    Stopped,
    /// The connection to the service broke before it answered, or could not be made: which is not known, and so
    /// not whether it has the question.
    NoConnection,
    /// Nothing answers where the service is asked.
    NobodyThere,
    /// There is no site of the name the service is asked at, as far as the browser can find out.
    NoSuchName,
    /// The service did not answer in time.
    TookTooLong,
    /// Whoever answers where the service is asked did not prove to be that site.
    NotProven,
    /// The service pointed elsewhere, where the browser sends nothing.
    PointedElsewhere,
    /// The service needs a key, and there is none.
    NoKey(NoKey),
    /// The service did not take the key, which has this name, or asks for one though it has none.
    KeyRefused(Option<&'static str>),
    /// The service declined to answer.
    Declined,
    /// The service takes no more questions for a while.
    Busy,
    /// The service had an error.
    Error,
    /// The answer broke off.
    Cut,
    /// The answer has no text.
    Empty,
    /// The answer is not in the service's format.
    Unreadable,
    /// The answer is longer than what is kept of one ([`super::MAX_TURN_BYTES`]).
    TooLong,
    /// The service stopped at the longest answer it gives.
    AtItsLongest,
    /// The conversation takes no more questions ([`super::MAX_TURNS`]).
    Full,
    /// It takes none for a square that is locked or left out now, whose text would go with it
    /// ([`Standing::for_who_asks`]).
    KeptBack,
}

/// What the user can do about how a conversation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Stop the answer ([`AiConversation::stop`]).
    Stop,
    /// Ask the last question again ([`AiConversation::retry`]): what there is of its answer goes.
    TryAgain,
    /// Start another conversation with the service.
    StartAnother,
}

impl Act {
    /// What it is called, wherever it is offered.
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "Stop",
            Self::TryAgain => "Try again",
            Self::StartAnother => "Start another",
        }
    }
}

impl Standing {
    /// What the user is told of it, in one sentence or two, when there is something to tell. `service` is
    /// the conversation's ([`AiConversation::service`]), `waited` how long ago it was asked, and `asks`
    /// whether Enter in the field of the next question asks one now.
    pub fn says(self, service: &AiService, waited: Duration, asks: bool) -> Option<String> {
        let (who, at) = (service.id().name(), service.endpoint.authority());
        let stays_here = service.stays_here();
        Some(match self {
            Self::Settled => return None,
            Self::Waiting if waited < LONG_WAIT => format!("Waiting for {who}…"),
            Self::Waiting => format!("Waiting for {who}… {} s", waited.as_secs()),
            Self::Answering if asks => {
                format!("{who} is answering… Enter stops this answer and asks the next question.")
            }
            Self::Answering => format!("{who} is answering…"),
            Self::Stopped => "You stopped this answer.".to_owned(),
            Self::NoConnection | Self::NoSuchName if stays_here => {
                format!("The connection to {at} on this computer broke, or could not be made.")
            }
            Self::NoConnection => format!(
                "The connection to {who} broke, or could not be made. It may have your question all the same."
            ),
            Self::NobodyThere if stays_here => {
                format!("Nothing answers at {at} on this computer. Start your AI service there.")
            }
            Self::NobodyThere => format!("Nothing answers for {who} at {at}."),
            Self::NoSuchName => {
                format!("There is no site called {at} for {who}. Check that you are online.")
            }
            Self::TookTooLong => format!("{who} took too long to answer."),
            Self::NotProven => {
                format!("What answers at {at} could not prove that it is {at}. Nothing was sent.")
            }
            Self::PointedElsewhere => format!(
                "{who} pointed to another address. rweb sends a question to the service's own only."
            ),
            Self::NoKey(NoKey::NotSet(name)) => format!(
                "{who} needs a key, and none is set. Nothing was sent. Quit rweb and start it from \
                 a terminal with {name} set."
            ),
            Self::NoKey(NoKey::NotOne(name)) => format!(
                "{who} needs a key, and what {name} holds is not one. Nothing was sent. Quit rweb \
                 and start it from a terminal with a key there."
            ),
            Self::KeyRefused(Some(name)) => format!(
                "{who} did not take the key in {name}. Quit rweb and start it from a terminal with \
                 one that it takes."
            ),
            Self::KeyRefused(None) => format!("{who} asks for a key, and rweb has none for it."),
            Self::Declined => {
                format!("{who} declined to answer. Ask in other words, or try again.")
            }
            Self::Busy => {
                format!("{who} takes no more questions for now. Wait a little, then try again.")
            }
            Self::Error => {
                format!("{who} answered with an error. The developer tools say which.")
            }
            Self::Cut => format!("The answer of {who} broke off before its end."),
            Self::Empty => format!("{who} answered with no text."),
            Self::Unreadable => format!("{who} answered in a way rweb cannot read."),
            Self::TooLong => {
                "This answer is longer than rweb keeps, so its end is missing.".to_owned()
            }
            Self::AtItsLongest => format!(
                "{who} stopped at the longest answer it gives. Ask it to go on, or try again."
            ),
            Self::Full => AskRefused::Full.says(),
            Self::KeptBack => AskRefused::Locked.says(),
        })
    }

    /// How long until it is said in other words though nothing happened, when the service was asked `waited`
    /// ago. `None` when time alone changes nothing.
    pub fn changes_in(self, waited: Duration) -> Option<Duration> {
        let next = Duration::from_secs(waited.as_secs() + 1).max(LONG_WAIT);
        (self == Self::Waiting).then(|| next - waited)
    }

    /// What is said in the one place there is for it, of a conversation that stands so and may take no
    /// question: `now` is why it takes none ([`crate::tabs::Tabs::goes`]), and `asked` why it did not take
    /// the one that was asked last.
    ///
    /// An answer on its way comes first, for the user can stop that. A square that is kept back does before
    /// how the last answer ended: that question cannot be asked again either. That the conversation is full
    /// is said in the place of that only to who asks: the last question can be asked again.
    pub fn for_who_asks(self, now: Option<&AskRefused>, asked: Option<&AskRefused>) -> Self {
        match self {
            Self::Waiting | Self::Answering => self,
            _ if now == Some(&AskRefused::Locked) => Self::KeptBack,
            _ if now == Some(&AskRefused::Full) && asked == now => Self::Full,
            _ => self,
        }
    }

    /// Whether it says `why` no question was taken, so that nothing else has to.
    pub fn says_why(self, why: &AskRefused) -> bool {
        matches!(
            (self, why),
            (Self::Full, AskRefused::Full) | (Self::KeptBack, AskRefused::Locked)
        )
    }

    /// The one thing the user is offered with that. None without a key: the browser gets one only when it
    /// is started again.
    pub fn act(self) -> Option<Act> {
        match self {
            // Nor where trying again would ask one that is not who it says.
            Self::Settled | Self::NoKey(_) | Self::NotProven => None,
            Self::Waiting | Self::Answering => Some(Act::Stop),
            Self::Full | Self::KeptBack => Some(Act::StartAnother),
            Self::Stopped
            | Self::NoConnection
            | Self::NobodyThere
            | Self::NoSuchName
            | Self::TookTooLong
            | Self::PointedElsewhere
            | Self::KeyRefused(_)
            | Self::Declined
            | Self::Busy
            | Self::Error
            | Self::Cut
            | Self::Empty
            | Self::Unreadable
            | Self::TooLong
            | Self::AtItsLongest => Some(Act::TryAgain),
        }
    }

    /// Whether it says how the last answer of the conversation ended.
    pub(super) fn is_of_an_ending(self) -> bool {
        matches!(self, Self::Stopped | Self::TooLong | Self::AtItsLongest)
    }
}

impl AskRefused {
    /// Why nothing was asked, as a sentence.
    pub fn says(&self) -> String {
        let why = self.to_string();
        let mut letters = why.chars();
        let first = letters.next().map(char::to_uppercase);
        let first: String = first.into_iter().flatten().collect();
        format!("{first}{}.", letters.as_str())
    }
}

impl AiConversation {
    /// How it stands now. It is made of what the conversation holds each time, and kept nowhere.
    pub fn standing(&self) -> Standing {
        let ending = match (&self.exchange, self.turns.last()) {
            (AiExchange::Streaming { partial, .. }, _) if partial.trim().is_empty() => {
                return Standing::Waiting;
            }
            (AiExchange::Streaming { .. }, _) => return Standing::Answering,
            (AiExchange::Unconfigured { lacks }, _) => return Standing::NoKey(*lacks),
            (AiExchange::Failed { error, .. }, _) => return self.failed_with(error),
            (AiExchange::Idle, None) => return Standing::Settled,
            // No answer came, and nothing failed.
            (AiExchange::Idle, Some(AiTurn::Question(_))) => Ending::Stopped,
            (AiExchange::Idle, Some(AiTurn::Answer { ending, .. })) => *ending,
        };
        match ending {
            Ending::Stopped => Standing::Stopped,
            // Nor can the service be asked to go on.
            Ending::Whole | Ending::Length | Ending::TooLong if self.is_full() => Standing::Full,
            Ending::Length => Standing::AtItsLongest,
            Ending::TooLong => Standing::TooLong,
            Ending::Whole => Standing::Settled,
        }
    }

    /// How it stands when the last request brought `error`.
    fn failed_with(&self, error: &AiError) -> Standing {
        match error {
            AiError::Network(e) => match e.kind() {
                FetchErrorKind::Refused => Standing::NobodyThere,
                FetchErrorKind::NameUnknown => Standing::NoSuchName,
                FetchErrorKind::TimedOut => Standing::TookTooLong,
                FetchErrorKind::Certificate => Standing::NotProven,
                FetchErrorKind::Redirect => Standing::PointedElsewhere,
                FetchErrorKind::Unreadable => Standing::Unreadable,
                // `Other`, and any kind that these words do not know.
                _ => Standing::NoConnection,
            },
            AiError::Redirected => Standing::PointedElsewhere,
            AiError::KeyRefused(name) => Standing::KeyRefused(*name),
            // Too many questions, no service at the moment, and one that has too much to do.
            AiError::Status {
                status: 429 | 503 | 529,
                ..
            } => Standing::Busy,
            AiError::Status { .. } | AiError::Service(_) => Standing::Error,
            AiError::Declined(_) => Standing::Declined,
            AiError::Lost(_) | AiError::Cut => Standing::Cut,
            AiError::Empty => Standing::Empty,
            AiError::Unreadable(_) => Standing::Unreadable,
        }
    }
}

#[cfg(test)]
mod tests {
    use rweb_runtime::transport::FetchError;

    use super::super::tests::{KEY, Keys, NONE, exchange, talk, text};
    use super::super::{AiEvent, AiPrompt, AskRefused, MAX_TURNS};
    use super::*;
    use crate::providers::{Endpoint, ProviderId, SecretLookup};
    use ProviderId::{Claude, Local};

    /// Asks `question` with `keys`: the request's generation, if one was made.
    fn ask(c: &mut AiConversation, question: &str, keys: &dyn SecretLookup) -> u64 {
        let asked = c.ask(AiPrompt::new(question), keys, &|_| false);
        asked.map_or(0, |ask| ask.generation())
    }

    /// What the user is told of `c`, that was asked just now and with nothing typed, and what they can do.
    fn says(c: &AiConversation) -> (String, Option<Act>) {
        let standing = c.standing();
        let says = standing.says(c.service(), Duration::ZERO, false);
        (says.unwrap_or_default(), standing.act())
    }

    fn is(c: &AiConversation, standing: Standing, words: &str, act: Option<Act>) {
        assert_eq!(c.standing(), standing);
        assert_eq!(says(c), (words.to_owned(), act), "{standing:?}");
    }

    #[test]
    fn an_answer_stands_as_far_as_it_came() {
        let mut c = talk(Claude);
        is(&c, Standing::Settled, "", None);
        let n = ask(&mut c, "a", &KEY);
        let waits = "Waiting for Claude…";
        is(&c, Standing::Waiting, waits, Some(Act::Stop));
        // How long that has been is said once it is long, and by whoever has a clock.
        let after = |waited, typed| Standing::Waiting.says(c.service(), waited, typed);
        for (waited, says) in [
            (Duration::from_millis(4999), waits.to_owned()),
            (Duration::from_millis(5999), format!("{waits} 5 s")),
            (Duration::from_secs(125), format!("{waits} 125 s")),
        ] {
            assert_eq!(after(waited, false), Some(says));
        }
        // White space is no word.
        c.apply(text(n, " \n"));
        assert_eq!(c.standing(), Standing::Waiting);
        c.apply(text(n, "b"));
        let answers = "Claude is answering…";
        is(&c, Standing::Answering, answers, Some(Act::Stop));
        let typing = c.standing().says(c.service(), Duration::MAX, true);
        let does = "Enter stops this answer and asks the next question.";
        assert_eq!(typing, Some(format!("{answers} {does}")));
        c.apply(AiEvent::Ended {
            generation: n,
            ending: Ending::Whole,
        });
        is(&c, Standing::Settled, "", None);
    }

    #[test]
    fn how_an_answer_ended_is_said_until_the_next_question() {
        let again = Some(Act::TryAgain);
        let stopped = "You stopped this answer.";
        // Whether anything had come or not.
        for came in ["", "b"] {
            let mut c = talk(Claude);
            let n = ask(&mut c, "a", &KEY);
            c.apply(text(n, came));
            c.stop();
            is(&c, Standing::Stopped, stopped, again);
            ask(&mut c, "c", &KEY);
            assert_eq!(c.standing(), Standing::Waiting);
        }
        for (ending, standing, words) in [
            (
                Ending::Length,
                Standing::AtItsLongest,
                "Claude stopped at the longest answer it gives. Ask it to go on, or try again.",
            ),
            (
                Ending::TooLong,
                Standing::TooLong,
                "This answer is longer than rweb keeps, so its end is missing.",
            ),
        ] {
            let mut c = talk(Claude);
            let generation = ask(&mut c, "a", &KEY);
            c.apply(text(generation, "b"));
            c.apply(AiEvent::Ended { generation, ending });
            is(&c, standing, words, again);
        }
    }

    #[test]
    fn why_no_answer_came_is_said_by_its_kind_and_not_as_the_service_says_it() {
        const SAID: &str = "Out of hats";
        let said = || Some(SAID.to_owned());
        let status = |status| AiError::Status {
            status,
            message: said(),
        };
        let error = "Claude answered with an error. The developer tools say which.";
        let busy = "Claude takes no more questions for now. Wait a little, then try again.";
        let elsewhere =
            "Claude pointed to another address. rweb sends a question to the service's own only.";
        let unreadable = "Claude answered in a way rweb cannot read.";
        let network = |kind| AiError::Network(FetchError::new(kind, SAID));
        for (why, standing, words) in [
            (
                network(FetchErrorKind::Other),
                Standing::NoConnection,
                "The connection to Claude broke, or could not be made. It may have your question all the same.",
            ),
            (
                network(FetchErrorKind::Refused),
                Standing::NobodyThere,
                "Nothing answers for Claude at api.anthropic.com.",
            ),
            (
                network(FetchErrorKind::NameUnknown),
                Standing::NoSuchName,
                "There is no site called api.anthropic.com for Claude. Check that you are online.",
            ),
            (
                network(FetchErrorKind::TimedOut),
                Standing::TookTooLong,
                "Claude took too long to answer.",
            ),
            (
                network(FetchErrorKind::Certificate),
                Standing::NotProven,
                "What answers at api.anthropic.com could not prove that it is api.anthropic.com. \
                 Nothing was sent.",
            ),
            (
                network(FetchErrorKind::Redirect),
                Standing::PointedElsewhere,
                elsewhere,
            ),
            (
                network(FetchErrorKind::Unreadable),
                Standing::Unreadable,
                unreadable,
            ),
            (AiError::Redirected, Standing::PointedElsewhere, elsewhere),
            (
                AiError::KeyRefused(Some("ANTHROPIC_API_KEY")),
                Standing::KeyRefused(Some("ANTHROPIC_API_KEY")),
                "Claude did not take the key in ANTHROPIC_API_KEY. Quit rweb and start it from a \
                 terminal with one that it takes.",
            ),
            (
                AiError::KeyRefused(None),
                Standing::KeyRefused(None),
                "Claude asks for a key, and rweb has none for it.",
            ),
            (status(400), Standing::Error, error),
            (status(500), Standing::Error, error),
            (AiError::Service(said()), Standing::Error, error),
            (status(429), Standing::Busy, busy),
            (status(503), Standing::Busy, busy),
            (status(529), Standing::Busy, busy),
            (
                AiError::Declined(said()),
                Standing::Declined,
                "Claude declined to answer. Ask in other words, or try again.",
            ),
            (
                AiError::Lost(SAID.into()),
                Standing::Cut,
                "The answer of Claude broke off before its end.",
            ),
            (
                AiError::Cut,
                Standing::Cut,
                "The answer of Claude broke off before its end.",
            ),
            (
                AiError::Empty,
                Standing::Empty,
                "Claude answered with no text.",
            ),
            (AiError::Unreadable(SAID), Standing::Unreadable, unreadable),
        ] {
            let mut c = talk(Claude);
            let generation = ask(&mut c, "a", &KEY);
            c.apply(text(generation, "half"));
            c.apply(AiEvent::Failed {
                generation,
                error: why,
            });
            let act = (standing != Standing::NotProven).then_some(Act::TryAgain);
            is(&c, standing, words, act);
            assert!(!words.contains(SAID), "{words}");
            // Nor does the document say anything of it. It has what came, but for what was taken back.
            let shown = format!("{:?}", c.to_document());
            assert!(!shown.contains(SAID), "{shown}");
            assert_eq!(shown.contains("half"), standing != Standing::Declined);
            // What is offered can be done.
            assert!(c.retry(&KEY, &|_| false).is_ok());
        }
    }

    #[test]
    fn a_service_on_this_computer_is_known_by_its_address() {
        let there = |id, url: &str, kind| {
            let service = AiService {
                endpoint: Endpoint::parse(url).unwrap(),
                ..talk(id).service().clone()
            };
            let mut c = AiConversation::new(service);
            let generation = ask(&mut c, "a", &KEY);
            let error = AiError::Network(FetchError::new(kind, "it failed"));
            c.apply(AiEvent::Failed { generation, error });
            (c.standing(), says(&c).0)
        };
        for (id, url, at) in [
            (Local, "http://127.0.0.1:11434/v1/chat", "127.0.0.1:11434"),
            (Claude, "http://[::1]:8080/v1/messages", "[::1]:8080"),
            (Local, "http://localhost/v1/chat", "localhost"),
        ] {
            let nobody =
                format!("Nothing answers at {at} on this computer. Start your AI service there.");
            let refused = there(id, url, FetchErrorKind::Refused);
            assert_eq!(refused, (Standing::NobodyThere, nobody));
            // Only where the connection was refused is it known that there is nothing.
            let broke =
                format!("The connection to {at} on this computer broke, or could not be made.");
            let other = there(id, url, FetchErrorKind::Other);
            assert_eq!(other, (Standing::NoConnection, broke));
        }
        for kind in [FetchErrorKind::Refused, FetchErrorKind::Other] {
            let (_, away) = there(Local, "https://ai.test:8080/v1/chat", kind);
            assert!(!away.contains("this computer"), "{away}");
        }
    }

    #[test]
    fn a_missing_key_is_named_and_nothing_is_offered() {
        let mut c = talk(Claude);
        ask(&mut c, "a", &NONE);
        let missing = "Claude needs a key, and none is set. Nothing was sent. Quit rweb and start it \
                       from a terminal with ANTHROPIC_API_KEY set.";
        let name = "ANTHROPIC_API_KEY";
        is(&c, Standing::NoKey(NoKey::NotSet(name)), missing, None);
        // One that no request can carry is not shown.
        let _ = c.retry(&Keys("not a key"), &|_| false).unwrap_err();
        let none = "Claude needs a key, and what ANTHROPIC_API_KEY holds is not one. Nothing was \
                    sent. Quit rweb and start it from a terminal with a key there.";
        is(&c, Standing::NoKey(NoKey::NotOne(name)), none, None);
    }

    #[test]
    fn a_full_conversation_says_so_when_nothing_else_is_to_say() {
        let mut c = talk(Local);
        while c.turns().len() < MAX_TURNS - 2 {
            exchange(&mut c, "a", "b");
        }
        assert_eq!(c.standing(), Standing::Settled);
        for (ending, standing) in [
            (Ending::Whole, Standing::Full),
            (Ending::Length, Standing::Full),
            (Ending::TooLong, Standing::Full),
            (Ending::Stopped, Standing::Stopped),
        ] {
            let mut c = c.clone();
            let generation = ask(&mut c, "a", &NONE);
            assert_eq!(c.standing(), Standing::Waiting);
            c.apply(text(generation, "b"));
            c.apply(AiEvent::Ended { generation, ending });
            assert_eq!(c.standing(), standing, "{ending:?}");
        }
        let full = "This conversation is full: start another.";
        exchange(&mut c, "a", "b");
        is(&c, Standing::Full, full, Some(Act::StartAnother));
        // In the words of who asks another.
        let refused = c.ask(AiPrompt::new("a"), &NONE, &|_| false).unwrap_err();
        assert_eq!(refused, AskRefused::Full);
        assert_eq!(format!("{refused}.").to_lowercase(), full.to_lowercase());
    }

    #[test]
    fn what_is_said_of_waiting_changes_once_a_second_when_that_is_long() {
        let after = |ms| Standing::Waiting.changes_in(Duration::from_millis(ms));
        for (waited, rest) in [
            (0, 5000),
            (1, 4999),
            (4999, 1),
            (5000, 1000),
            (6400, 600),
            (125_000, 1000),
        ] {
            assert_eq!(after(waited), Some(Duration::from_millis(rest)), "{waited}");
            // It is what it says that changes then, and nothing before that.
            let service = talk(Local).service().clone();
            let says = |ms| Standing::Waiting.says(&service, Duration::from_millis(ms), false);
            assert_ne!(says(waited), says(waited + rest));
            assert_eq!(says(waited), says(waited + rest - 1));
        }
        for standing in [Standing::Settled, Standing::Answering, Standing::Stopped] {
            assert_eq!(standing.changes_in(Duration::ZERO), None, "{standing:?}");
        }
    }

    #[test]
    fn why_no_question_is_taken_is_said_in_one_place() {
        let (locked, full) = (AskRefused::Locked, AskRefused::Full);
        let missing = Standing::NoKey(NoKey::NotSet("ANTHROPIC_API_KEY"));
        let ends = [
            Standing::Settled,
            Standing::Stopped,
            Standing::Error,
            missing,
        ];
        for stands in ends {
            assert_eq!(stands.for_who_asks(None, None), stands);
            assert_eq!(
                stands.for_who_asks(Some(&locked), None),
                Standing::KeptBack,
                "nor can the last question be asked again"
            );
            // That it is full does not keep the last question back: it is said when another was asked.
            assert_eq!(stands.for_who_asks(Some(&full), None), stands);
            let asked = stands.for_who_asks(Some(&full), Some(&full));
            assert_eq!(asked, Standing::Full);
            // What was said of a question is not said once it is not so any more, and nothing else is.
            assert_eq!(stands.for_who_asks(None, Some(&full)), stands);
            assert_eq!(stands.for_who_asks(None, Some(&locked)), stands);
            assert_eq!(
                stands.for_who_asks(None, Some(&AskRefused::Nothing)),
                stands
            );
        }
        // What is on its way can be stopped, and why the next question is not taken stands elsewhere.
        for stands in [Standing::Waiting, Standing::Answering] {
            for why in [&locked, &full] {
                assert_eq!(stands.for_who_asks(Some(why), Some(why)), stands);
                assert!(!stands.says_why(why));
            }
        }
        for (stands, why, other) in [
            (Standing::KeptBack, &locked, &full),
            (Standing::Full, &full, &locked),
        ] {
            assert!(stands.says_why(why) && !stands.says_why(other));
            assert_eq!(stands.act(), Some(Act::StartAnother));
            let says = stands.says(talk(Claude).service(), Duration::ZERO, false);
            assert_eq!(says, Some(why.says()));
        }
        assert_eq!(AskRefused::Nothing.says(), "Type a question.");
    }

    #[test]
    fn what_can_be_done_is_called_the_same_everywhere() {
        let labels = [Act::Stop, Act::TryAgain, Act::StartAnother].map(Act::label);
        assert_eq!(labels, ["Stop", "Try again", "Start another"]);
    }
}
