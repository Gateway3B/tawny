//! Who the client is acting as, established before anything asks the server
//! for data.
//!
//! This lives above the UI rather than inside it because of ordering: the
//! library is per account now, so every read answers 401 until a session
//! exists. `AppStateProvider` bootstraps the session here; a first launch
//! refetches every cached read once its guest account exists.

use dioxus::{
    core::{CapturedError, Task},
    fullstack::ServerFnError,
    prelude::*,
};

use crate::{
    api::{create_guest_account, current_account},
    models::Account,
};

/// Where the session is in its bootstrap.
///
/// `Failed` is a first-class state rather than a toast: a client pointed at an
/// unreachable backend cannot proceed, and the only useful next action is to
/// change the address - so the message has to reach the screen that owns that
/// input.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionStatus {
    Connecting,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy)]
pub struct Session {
    pub account: Signal<Option<Account>>,
    pub status: Signal<SessionStatus>,
    connection: Signal<u64>,
}

impl Session {
    /// Discard an asynchronous result if the reviewed account is no longer
    /// shown. This does not authorize the request; the server checks too.
    pub fn matches(self, expected_owner: &str) -> bool {
        self.account
            .peek()
            .as_ref()
            .is_some_and(|account| account.id == expected_owner)
    }

    /// The server wrote the cookie; retain only the account display state.
    pub fn adopt(&mut self, account: Account) {
        self.account.set(Some(account));
        self.status.set(SessionStatus::Ready);
    }

    /// Signing out, or changing account or backend: the remembered account
    /// must not come back the next time the server cannot be reached.
    pub fn forget(&mut self) {
        self.account.set(None);
        forget_remembered_account();
    }

    /// A native WebView reload keeps this Rust state alive. Reconnect through
    /// the provider instead, so the old request is cancelled before retrying.
    pub fn reconnect(&mut self) {
        self.forget();
        self.status.set(SessionStatus::Connecting);
        self.connection += 1;
    }

    pub fn is_reconnecting(self) -> bool {
        (self.connection)() > 0 && matches!((self.status)(), SessionStatus::Connecting)
    }
}

/// Create the session context and bootstrap it.
///
/// Called once, from `AppStateProvider`, so that every consumer below it -
/// including the library sync in that same component - can rely on the account
/// existing before it asks for anything.
pub fn use_session_provider() -> Session {
    let mut session = use_context_provider(|| Session {
        account: Signal::new(None),
        status: Signal::new(SessionStatus::Connecting),
        connection: Signal::new(0),
    });

    let mut pending = use_signal(|| None::<Task>);

    use_effect(move || {
        let connection = (session.connection)();
        if let Some(task) = *pending.peek() {
            task.cancel();
        }
        let task = spawn(async move {
            if connection > 0 {
                g3_cache::set_cache_owner(None).await;
            }
            #[cfg(not(feature = "native"))]
            let mut retries = None;
            loop {
                match connect().await {
                    Ok(account) => {
                        remember_account(&account);
                        session.adopt(account);
                        g3_cache::invalidate_all_cached();
                        return;
                    }
                    Err(ConnectError::Unreachable(error)) => {
                        // Connected before, and only the network is missing: carry
                        // on as that account with what the device cached, and
                        // confirm it once the server answers. The setup screen is
                        // for a backend never reached, not a phone on a train.
                        let Some(account) = remembered_account().await else {
                            session.status.set(SessionStatus::Failed(error));
                            return;
                        };
                        if !session.matches(&account.id) {
                            session.adopt(account);
                        }
                        // No script to wake it: try again on the script's interval.
                        #[cfg(feature = "native")]
                        crate::native_page::sleep(15_000).await;
                        #[cfg(not(feature = "native"))]
                        {
                            let retries =
                                retries.get_or_insert_with(|| document::eval(RETRY_WHEN_JS));
                            if retries.recv::<bool>().await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(ConnectError::Refused(error)) => {
                        session.status.set(SessionStatus::Failed(error));
                        return;
                    }
                }
            }
        });
        pending.set(Some(task));
    });

    session
}

/// Why a connection attempt did not produce an account.
enum ConnectError {
    /// The server was not reached or did not answer. A missing network looks
    /// like this, and a remembered account can stand in until it is back.
    Unreachable(String),
    /// The server answered, and would not give this device an account.
    Refused(String),
}

const COULD_NOT_CONNECT: &str =
    "Could not connect to Tawny. Check the server address and try again.";

/// Wakes a remembered but unconfirmed session to try again: when the device
/// says it is online, when the app comes back into view, and every so often.
#[cfg(not(feature = "native"))]
const RETRY_WHEN_JS: &str = r#"
let waiting = null;
const retry = () => {
    if (waiting) return;
    waiting = setTimeout(() => { waiting = null; dioxus.send(true); }, 500);
};
window.addEventListener('online', retry);
document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') retry();
});
setInterval(() => { if (document.visibilityState === 'visible') retry(); }, 15000);
await new Promise(() => {});
"#;

async fn connect() -> Result<Account, ConnectError> {
    use futures_util::future::{Either, select};

    let request = Box::pin(async {
        match current_account().await {
            Ok(account) => return Ok(account),
            // Only a server that answered gets to decide there is no session.
            // A request that never arrived says nothing about it, and a guest
            // minted on a connection that came back between the two calls
            // replaced the signed-in account with an empty one.
            Err(error) if is_unreachable(&error) => {
                return Err(ConnectError::Unreachable(COULD_NOT_CONNECT.into()));
            }
            Err(_) => {}
        }
        create_guest_account().await.map_err(|error| {
            if is_unreachable(&error) {
                ConnectError::Unreachable(COULD_NOT_CONNECT.into())
            } else {
                ConnectError::Refused(COULD_NOT_CONNECT.into())
            }
        })
    });
    // Bound the whole attempt, including a server that accepts a connection
    // but never replies. Dropping the losing future also cancels its request.
    let deadline = Box::pin(async {
        // On Dioxus Native the script would answer at once, and every attempt
        // would time out before its request left.
        #[cfg(feature = "native")]
        crate::native_page::sleep(20_000).await;
        #[cfg(not(feature = "native"))]
        {
            let mut timer = document::eval(
                "await new Promise(resolve => setTimeout(resolve, 20000)); dioxus.send(true);",
            );
            let _ = timer.recv::<bool>().await;
        }
        Err(ConnectError::Unreachable(
            "Connection timed out. Check your internet connection and try again.".to_string(),
        ))
    });
    match select(request, deadline).await {
        Either::Left((result, _)) | Either::Right((result, _)) => result,
    }
}

/// The request never got an answer from Tawny itself.
fn is_unreachable(error: &CapturedError) -> bool {
    match error.downcast_ref::<ServerFnError>() {
        Some(ServerFnError::Request(_) | ServerFnError::StreamError(_)) => true,
        // A proxy or tunnel in front of the server answering for it.
        Some(ServerFnError::ServerError { code, .. }) => (502..=504).contains(code),
        Some(_) => false,
        None => true,
    }
}

/// The account this device last connected as, so that a launch without a
/// network still opens the library it cached.
const REMEMBERED_ACCOUNT_KEY: &str = "tawny-account-v1";

fn remember_account(account: &Account) {
    let Ok(serialized) = serde_json::to_string(account) else {
        return;
    };
    #[cfg(feature = "native")]
    crate::native_page::storage::set(REMEMBERED_ACCOUNT_KEY, &serialized);
    #[cfg(not(feature = "native"))]
    {
        let literal = serde_json::to_string(&serialized).expect("a string is a valid JS literal");
        document::eval(&format!(
            "window.localStorage.setItem({REMEMBERED_ACCOUNT_KEY:?}, {literal});"
        ));
    }
}

fn forget_remembered_account() {
    #[cfg(feature = "native")]
    crate::native_page::storage::remove(REMEMBERED_ACCOUNT_KEY);
    #[cfg(not(feature = "native"))]
    document::eval(&format!(
        "window.localStorage.removeItem({REMEMBERED_ACCOUNT_KEY:?});"
    ));
}

async fn remembered_account() -> Option<Account> {
    #[cfg(feature = "native")]
    let raw = crate::native_page::storage::get(REMEMBERED_ACCOUNT_KEY)?;
    #[cfg(not(feature = "native"))]
    let mut eval = document::eval(&format!(
        "dioxus.send(window.localStorage.getItem({REMEMBERED_ACCOUNT_KEY:?}) ?? '');"
    ));
    #[cfg(not(feature = "native"))]
    let raw = eval.recv::<String>().await.ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn use_session() -> Session {
    use_context::<Session>()
}

/// Keep account guidance, while hiding transport and server internals.
pub fn readable(error: &str) -> String {
    for message in [
        "Enter an email address.",
        "That does not look like an email address.",
        "An account already uses that email.",
        "Use at least 8 characters.",
        "Use at most 512 characters.",
        "That email and password do not match an account.",
        "This account already has an email address.",
    ] {
        if error.contains(message) {
            return message.into();
        }
    }
    let lowered = error.to_lowercase();
    if lowered.contains("error sending request")
        || lowered.contains("failed to fetch")
        || lowered.contains("connect")
        || lowered.contains("network")
    {
        "Could not reach that server. Check the address and that it is running.".into()
    } else {
        "Something went wrong. Please try again.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_errors_show_guidance_without_transport_details() {
        assert_eq!(
            readable(
                "error receiving status code: That email and password do not match an account. (401)"
            ),
            "That email and password do not match an account."
        );
        assert_eq!(
            readable("error decoding response body: invalid JSON at line 1"),
            "Something went wrong. Please try again."
        );
    }

    #[test]
    fn only_a_server_that_answered_can_say_there_is_no_session() {
        use dioxus::fullstack::RequestError;

        let answered = |code| {
            CapturedError::from(ServerFnError::ServerError {
                message: "refused".into(),
                code,
                details: None,
            })
        };
        // No network: keep the remembered account, mint no guest.
        assert!(is_unreachable(&CapturedError::from(
            ServerFnError::Request(RequestError::Request("offline".into()))
        )));
        assert!(is_unreachable(&answered(502)));
        assert!(is_unreachable(&answered(504)));
        // The server answered: no session, or no account behind it.
        assert!(!is_unreachable(&answered(401)));
        assert!(!is_unreachable(&answered(500)));
    }

    #[test]
    fn a_result_from_an_old_account_no_longer_matches_after_switch_or_sign_out() {
        let mut dom = VirtualDom::new(|| rsx! {});
        dom.rebuild_in_place();
        dom.in_scope(ScopeId::ROOT, || {
            let mut session = Session {
                account: Signal::new(None),
                status: Signal::new(SessionStatus::Connecting),
                connection: Signal::new(0),
            };
            let account = |id: &str| Account {
                id: id.into(),
                display_name: "Fixture".into(),
                email: None,
                is_guest: true,
            };
            assert!(!session.matches("app_user:first"));
            session.adopt(account("app_user:first"));
            assert!(session.matches("app_user:first"));
            session.adopt(account("app_user:second"));
            assert!(!session.matches("app_user:first"));
            assert!(session.matches("app_user:second"));
            session.forget();
            assert!(!session.matches("app_user:second"));
            session.reconnect();
            assert!(session.is_reconnecting());
            assert!(matches!((session.status)(), SessionStatus::Connecting));
            session.adopt(account("app_user:third"));
            assert!(!session.is_reconnecting());
        });
    }
}
