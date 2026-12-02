//! One validator, two places: the same Rust rules check the form as you type and on the server.
//!
//! `check` is a plain function, compiled into both builds. In the browser, the `updated` hook runs
//! it on every keystroke (no request, so offline too). On submit, `register` runs on the server
//! and calls the very same `check` before saving, plus one rule only the server can know: whether
//! the username is taken. The messages can't drift, because there's only one copy of them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, ServerError, actions, server};

/// What the form sends. The same type in the browser and on the server.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct SignupForm {
    pub name: String,
    pub username: String,
    pub email: String,
    pub password: String,
    pub confirmation: String,
    /// Typed as text, so "abc" gets a message rather than failing to parse.
    pub age: String,
    pub terms: bool,
}

/// The form's fields, in the order they're shown, with their labels.
pub const FIELDS: [(&str, &str); 7] = [
    ("name", "Name"),
    ("username", "Username"),
    ("email", "Email"),
    ("password", "Password"),
    ("confirmation", "Confirm password"),
    ("age", "Age"),
    ("terms", "Terms"),
];

pub const RESERVED: [&str; 8] = [
    "admin", "root", "support", "system", "null", "api", "www", "me",
];

/// The one validator. Field errors, by field; empty when the form is good.
pub fn check(form: &SignupForm) -> BTreeMap<String, Vec<String>> {
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add =
        |field: &str, message: String| errors.entry(field.to_owned()).or_default().push(message);

    let name = form.name.trim();
    if name.is_empty() {
        add("name", "Enter your name.".into());
    } else if name.chars().count() > 40 {
        add("name", "Keep your name to 40 characters.".into());
    }

    let username = form.username.as_str();
    if username.is_empty() {
        add("username", "Pick a username.".into());
    } else {
        let length = username.chars().count();
        if !(3..=20).contains(&length) {
            add("username", "Usernames are 3 to 20 characters.".into());
        }
        if !username
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            add(
                "username",
                "Use only lowercase letters, digits and _.".into(),
            );
        }
        if RESERVED.contains(&username) {
            add("username", format!("\"{username}\" is reserved."));
        }
    }

    let email = form.email.trim();
    if email.is_empty() {
        add("email", "Enter your email.".into());
    } else if !looks_like_email(email) {
        add("email", "That doesn't look like an email address.".into());
    }

    let password = form.password.as_str();
    if password.is_empty() {
        add("password", "Choose a password.".into());
    } else {
        if password.chars().count() < 10 {
            add("password", "Use at least 10 characters.".into());
        }
        if !password.chars().any(|c| c.is_alphabetic())
            || !password.chars().any(|c| c.is_ascii_digit())
        {
            add("password", "Use at least one letter and one digit.".into());
        }
        if username.chars().count() >= 3
            && password.to_lowercase().contains(&username.to_lowercase())
        {
            add(
                "password",
                "Don't put your username in your password.".into(),
            );
        }
    }

    if !password.is_empty() && form.confirmation.is_empty() {
        add("confirmation", "Type your password again.".into());
    } else if form.confirmation != password {
        add("confirmation", "The passwords don't match.".into());
    }

    let age = form.age.trim();
    if age.is_empty() {
        add("age", "Enter your age.".into());
    } else {
        match age.parse::<u32>() {
            Err(_) => add("age", "Age must be a whole number.".into()),
            Ok(age) if age < 13 => add("age", "You must be 13 or older.".into()),
            Ok(age) if age > 130 => add("age", "That age doesn't look right.".into()),
            Ok(_) => {}
        }
    }

    if !form.terms {
        add("terms", "Accept the terms to sign up.".into());
    }

    errors
}

/// One `@`, something before it, and a dotted domain after it, with no spaces.
fn looks_like_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.contains('@')
        && !email.chars().any(char::is_whitespace)
        && domain.contains('.')
        && domain.split('.').all(|part| !part.is_empty())
}

/// The message the server adds when a username is taken: the one rule the browser can't know.
pub const TAKEN: &str = "That username is taken.";

/// Runs on the server: the same `check`, then whether the username is free, then saves.
#[server]
pub async fn register(form: SignupForm) -> Result<String, ServerError> {
    let mut errors = check(&form);
    if !form.username.is_empty() && server::taken(&form.username) {
        errors
            .entry("username".into())
            .or_default()
            .push(TAKEN.into());
    }
    if !errors.is_empty() {
        return Err(ServerError {
            status: 422,
            message: "The form has errors.".into(),
            errors,
        });
    }
    // Checked and saved under one lock, so two pages can't take the same name at once.
    match server::save(&form.username) {
        Some(n) => Ok(format!(
            "Welcome, {}! You're member #{n}. Try signing up as \"{}\" again.",
            form.name.trim(),
            form.username
        )),
        None => Err(ServerError::invalid("username", TAKEN)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod server {
    use std::collections::BTreeSet;
    use std::sync::{LazyLock, Mutex};

    /// Usernames in use: a few to start, and everyone registered since the server started.
    static TAKEN: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(|| {
        Mutex::new(
            ["matt", "taylor", "ferris", "laravel"]
                .into_iter()
                .map(String::from)
                .collect(),
        )
    });

    pub fn taken(username: &str) -> bool {
        TAKEN.lock().unwrap().contains(&username.to_lowercase())
    }

    /// Adds the name, and returns how many there are, or `None` if it was taken.
    pub fn save(username: &str) -> Option<usize> {
        let mut taken = TAKEN.lock().unwrap();
        taken.insert(username.to_lowercase()).then(|| taken.len())
    }
}

/// A field's message, for the panels: which field, its label, and what was said.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Said {
    field: String,
    label: String,
    message: String,
    /// Only the server can say this one.
    server_only: bool,
}

/// What one side said about the last submit.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Verdict {
    /// "", "ok", "errors", "skipped", "not-asked", "offline" or "failed".
    state: String,
    note: String,
    said: Vec<Said>,
}

/// What shows under a field: the message, and which side said it.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Shown {
    message: String,
    from: String,
}

#[derive(Serialize, Deserialize, Default, Component)]
#[component(template = "templates/signup.html", layout = "demos.signup")]
#[serde(default)]
pub struct Signup {
    #[serde(flatten)]
    pub form: SignupForm,
    /// "Skip the browser check": send the form to the server without running `check` first.
    pub skip_browser: bool,
    /// Fields the user has typed in: only these show the browser's messages.
    touched: Vec<String>,
    /// The server's messages from the last submit, by field, until that field is edited.
    server_errors: BTreeMap<String, Vec<String>>,
    /// Precomputed for the template: each field's message, if any.
    shown: BTreeMap<String, Shown>,
    /// Whether `check` passes right now.
    all_good: bool,
    /// How many of `check`'s messages there are right now, over every field.
    problems: usize,
    browser: Verdict,
    server: Verdict,
    /// After a submit that reached the server with errors: whether both sides said the same.
    agree: Option<bool>,
    /// The server's welcome, after a successful sign-up.
    welcome: Option<String>,
}

#[actions]
impl Signup {
    async fn mount(&mut self) {
        self.refresh();
    }

    /// Runs in the browser after each keystroke: the same `check` the server runs.
    fn updated(&mut self, field: &str) {
        if FIELDS.iter().any(|(name, _)| *name == field) {
            if !self.touched.iter().any(|t| t == field) {
                self.touched.push(field.to_owned());
            }
            // The server's message is about what was sent: editing the field retires it.
            self.server_errors.remove(field);
            // The password's rules depend on the username, and the confirmation's on the password.
            if field == "password" {
                self.server_errors.remove("confirmation");
            }
        }
        self.welcome = None;
        self.refresh();
    }

    pub async fn submit(&mut self) {
        self.welcome = None;
        self.agree = None;
        let form = self.form.clone();
        let found = check(&form);

        if self.skip_browser {
            self.browser = Verdict {
                state: "skipped".into(),
                note:
                    "Skipped: the form went straight to the server. For comparison, check() says:"
                        .into(),
                said: said(&found),
            };
        } else {
            // Every field counts now, typed in or not.
            self.touched = FIELDS.iter().map(|(name, _)| name.to_string()).collect();
            if !found.is_empty() {
                self.browser = Verdict {
                    state: "errors".into(),
                    note: "Stopped the submit. No request was made.".into(),
                    said: said(&found),
                };
                self.server = Verdict {
                    state: "not-asked".into(),
                    note: "Not asked: the browser caught it first.".into(),
                    said: vec![],
                };
                self.server_errors.clear();
                self.refresh();
                return;
            }
            self.browser = Verdict {
                state: "ok".into(),
                note: "All good. Sent it to the server.".into(),
                said: vec![],
            };
        }

        match register(form.clone()).await {
            Ok(welcome) => {
                self.server = Verdict {
                    state: "ok".into(),
                    note: "Ran check() again, found the username free, and saved.".into(),
                    said: vec![],
                };
                self.server_errors.clear();
                self.welcome = Some(welcome);
                self.form = SignupForm::default();
                self.touched.clear();
            }
            Err(error) if error.is_offline() => {
                self.server = Verdict {
                    state: "offline".into(),
                    note: "Couldn't reach it: you're offline. Nothing was saved, and your form is still here.".into(),
                    said: vec![],
                };
            }
            Err(error) if !error.errors.is_empty() => {
                self.server = Verdict {
                    state: "errors".into(),
                    note: format!("Rejected it ({}).", error.status),
                    said: said(&error.errors),
                };
                // Same messages, apart from the one only the server can know?
                let mut shared = error.errors.clone();
                if let Some(messages) = shared.get_mut("username") {
                    messages.retain(|m| m != TAKEN);
                }
                shared.retain(|_, messages| !messages.is_empty());
                self.agree = Some(shared == found);
                self.server_errors = error.errors;
            }
            Err(error) => {
                self.server = Verdict {
                    state: "failed".into(),
                    note: format!("Failed: {error}"),
                    said: vec![],
                };
            }
        }
        self.refresh();
    }

    #[on("online")]
    pub fn online(&mut self) {
        if self.server.state == "offline" {
            self.server.note = "Back online. Press Sign up to send it.".into();
        }
    }

    /// Starts again, keeping the toggle.
    pub fn reset(&mut self) {
        let skip = self.skip_browser;
        *self = Signup {
            skip_browser: skip,
            ..Default::default()
        };
        self.refresh();
    }
}

impl Signup {
    /// Re-runs `check` and works out what each field shows.
    fn refresh(&mut self) {
        let found = check(&self.form);
        self.all_good = found.is_empty();
        self.problems = found.values().map(Vec::len).sum();
        self.shown = shown(&found, &self.server_errors, &self.touched);
    }
}

/// Each field's message: the server's, if it said one about the field as sent, else the
/// browser's, once the field's been typed in.
fn shown(
    found: &BTreeMap<String, Vec<String>>,
    server: &BTreeMap<String, Vec<String>>,
    touched: &[String],
) -> BTreeMap<String, Shown> {
    let mut shown = BTreeMap::new();
    for (field, _) in FIELDS {
        let pick = if let Some(message) = server.get(field).and_then(|m| m.first()) {
            Some((message, "server"))
        } else if touched.iter().any(|t| t == field) {
            found
                .get(field)
                .and_then(|m| m.first())
                .map(|message| (message, "browser"))
        } else {
            None
        };
        if let Some((message, from)) = pick {
            shown.insert(
                field.to_owned(),
                Shown {
                    message: message.clone(),
                    from: from.into(),
                },
            );
        }
    }
    shown
}

/// Errors as a list for the panels, in the form's order.
fn said(errors: &BTreeMap<String, Vec<String>>) -> Vec<Said> {
    let mut out = Vec::new();
    for (field, label) in FIELDS {
        for message in errors.get(field).into_iter().flatten() {
            out.push(Said {
                field: field.into(),
                label: label.into(),
                message: message.clone(),
                server_only: message == TAKEN,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> SignupForm {
        SignupForm {
            name: "Ada Lovelace".into(),
            username: "ada_1815".into(),
            email: "ada@example.com".into(),
            password: "engine1843x".into(),
            confirmation: "engine1843x".into(),
            age: "36".into(),
            terms: true,
        }
    }

    fn errors_for(form: &SignupForm, field: &str) -> Vec<String> {
        check(form).get(field).cloned().unwrap_or_default()
    }

    #[test]
    fn a_good_form_passes() {
        assert!(check(&good()).is_empty(), "{:?}", check(&good()));
    }

    #[test]
    fn an_empty_form_fails_every_field() {
        let errors = check(&SignupForm::default());
        for (field, _) in FIELDS {
            if field != "confirmation" {
                assert!(errors.contains_key(field), "{field} should fail");
            }
        }
    }

    #[test]
    fn name_is_required_and_short() {
        let mut form = good();
        form.name = "   ".into();
        assert_eq!(errors_for(&form, "name"), ["Enter your name."]);
        form.name = "x".repeat(41);
        assert_eq!(
            errors_for(&form, "name"),
            ["Keep your name to 40 characters."]
        );
        form.name = "é".repeat(40);
        assert!(errors_for(&form, "name").is_empty());
    }

    #[test]
    fn username_rules() {
        let mut form = good();
        form.password = "zzzzzzzzz9".into();
        form.confirmation = form.password.clone();
        form.username = "ab".into();
        assert_eq!(
            errors_for(&form, "username"),
            ["Usernames are 3 to 20 characters."]
        );
        form.username = "a".repeat(21);
        assert_eq!(
            errors_for(&form, "username"),
            ["Usernames are 3 to 20 characters."]
        );
        form.username = "Ada".into();
        assert_eq!(
            errors_for(&form, "username"),
            ["Use only lowercase letters, digits and _."]
        );
        form.username = "ada-l".into();
        assert_eq!(
            errors_for(&form, "username"),
            ["Use only lowercase letters, digits and _."]
        );
        form.username = "admin".into();
        assert_eq!(errors_for(&form, "username"), ["\"admin\" is reserved."]);
        form.username = "root".into();
        assert_eq!(errors_for(&form, "username"), ["\"root\" is reserved."]);
        form.username = "abc_123".into();
        assert!(errors_for(&form, "username").is_empty());
    }

    #[test]
    fn email_format() {
        let mut form = good();
        for bad in [
            "ada",
            "ada@",
            "@example.com",
            "ada@example",
            "ada@@example.com",
            "ada @example.com",
            "ada@example..com",
        ] {
            form.email = bad.into();
            assert_eq!(
                errors_for(&form, "email"),
                ["That doesn't look like an email address."],
                "{bad}"
            );
        }
        form.email = "  ".into();
        assert_eq!(errors_for(&form, "email"), ["Enter your email."]);
        form.email = "a.b+c@mail.example.co.uk".into();
        assert!(errors_for(&form, "email").is_empty());
    }

    #[test]
    fn password_rules() {
        let mut form = good();
        let set = |form: &mut SignupForm, password: &str| {
            form.password = password.into();
            form.confirmation = password.into();
        };
        set(&mut form, "abc123");
        assert_eq!(
            errors_for(&form, "password"),
            ["Use at least 10 characters."]
        );
        set(&mut form, "abcdefghijk");
        assert_eq!(
            errors_for(&form, "password"),
            ["Use at least one letter and one digit."]
        );
        set(&mut form, "12345678901");
        assert_eq!(
            errors_for(&form, "password"),
            ["Use at least one letter and one digit."]
        );
        set(&mut form, "my_ADA_1815_pw");
        assert_eq!(
            errors_for(&form, "password"),
            ["Don't put your username in your password."]
        );
        set(&mut form, "");
        assert_eq!(errors_for(&form, "password"), ["Choose a password."]);
    }

    #[test]
    fn confirmation_matches() {
        let mut form = good();
        form.confirmation = "".into();
        assert_eq!(
            errors_for(&form, "confirmation"),
            ["Type your password again."]
        );
        form.confirmation = "engine1843y".into();
        assert_eq!(
            errors_for(&form, "confirmation"),
            ["The passwords don't match."]
        );
    }

    #[test]
    fn age_is_a_number_and_13_or_more() {
        let mut form = good();
        for (age, message) in [
            ("", "Enter your age."),
            ("abc", "Age must be a whole number."),
            ("-3", "Age must be a whole number."),
            ("12.5", "Age must be a whole number."),
            ("12", "You must be 13 or older."),
            ("200", "That age doesn't look right."),
        ] {
            form.age = age.into();
            assert_eq!(errors_for(&form, "age"), [message], "{age}");
        }
        form.age = " 13 ".into();
        assert!(errors_for(&form, "age").is_empty());
    }

    #[test]
    fn terms_must_be_accepted() {
        let mut form = good();
        form.terms = false;
        assert_eq!(errors_for(&form, "terms"), ["Accept the terms to sign up."]);
    }

    #[test]
    fn only_touched_fields_show_the_browsers_messages_and_the_server_wins() {
        let found = check(&SignupForm::default());
        let mut server = BTreeMap::new();
        server.insert("username".to_string(), vec![TAKEN.to_string()]);
        let shown = shown(&found, &server, &["name".to_string()]);
        assert_eq!(
            shown["name"],
            Shown {
                message: "Enter your name.".into(),
                from: "browser".into()
            }
        );
        assert_eq!(
            shown["username"],
            Shown {
                message: TAKEN.into(),
                from: "server".into()
            }
        );
        assert!(!shown.contains_key("email"));
    }

    #[test]
    fn the_component_state_round_trips_through_json() {
        let mut signup = Signup {
            form: good(),
            touched: vec!["name".into()],
            ..Default::default()
        };
        signup.refresh();
        let json = serde_json::to_value(&signup).unwrap();
        assert_eq!(json["username"], "ada_1815");
        let back: Signup = serde_json::from_value(json).unwrap();
        assert_eq!(back.form, good());
        assert!(back.all_good);
    }

    /// `register` needs no runtime natively: poll it to the end.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
        }
    }

    #[test]
    fn typing_then_submitting_with_and_without_the_browser_check() {
        block_on(async {
            use unscripted_ui::testing::test;
            let mut page = test::<Signup>(serde_json::json!({})).await;
            page.assert_see("check() finds 6 problems")
                .assert_dont_see("Enter your email.");

            // Typing shows the browser's message for that field only.
            page.set("username", "Root").await;
            page.assert_see("Use only lowercase letters, digits and _.")
                .assert_dont_see("Enter your email.");

            // Submitting with the check on stops in the browser: the server isn't asked.
            page.call("submit", serde_json::json!([])).await;
            page.assert_see("Stopped the submit")
                .assert_see("Not asked")
                .assert_see("Enter your email.");

            // Skipping it: the server says the same, and both panels agree.
            page.set("skip_browser", true).await;
            page.call("submit", serde_json::json!([])).await;
            page.assert_see("Rejected it (422)")
                .assert_see("Same messages from both");
            assert_eq!(
                page.component().server_errors,
                check(&page.component().form)
            );

            // A good form with a taken name: only the server can say so.
            for (field, value) in [
                ("name", "Matt"),
                ("username", "ferris"),
                ("email", "m@example.com"),
                ("password", "longpass123"),
                ("confirmation", "longpass123"),
                ("age", "40"),
            ] {
                page.set(field, value).await;
            }
            page.set("terms", true).await;
            page.assert_see("All good, says check()");
            page.set("skip_browser", false).await;
            page.call("submit", serde_json::json!([])).await;
            page.assert_see("All good. Sent it to the server.")
                .assert_see(TAKEN)
                .assert_see("server only");

            // A free name: saved, and the form starts again.
            page.set("username", "ferris_2").await;
            // Editing the field retires the server's message under it (the panel keeps the last submit).
            assert!(!page.component().shown.contains_key("username"));
            page.call("submit", serde_json::json!([])).await;
            page.assert_see("Welcome, Matt!");
            assert_eq!(page.component().form, SignupForm::default());
        });
    }

    #[test]
    fn the_server_runs_the_same_check_and_knows_whos_taken() {
        block_on(async {
            let mut form = good();
            form.age = "9".into();
            let error = register(form.clone()).await.unwrap_err();
            assert_eq!(error.status, 422);
            assert_eq!(error.errors, check(&form));

            form.username = "matt".into();
            form.age = "40".into();
            let error = register(form.clone()).await.unwrap_err();
            assert_eq!(error.errors["username"], [TAKEN]);

            form.username = "fresh_name".into();
            assert!(register(form.clone()).await.is_ok());
            assert_eq!(
                register(form).await.unwrap_err().errors["username"],
                [TAKEN]
            );
        });
    }
}
