//! Terminal OAuth sign-in flow (`account add --oauth`, `account reauth`): opens the
//! authorization URL in the browser when possible and races the loopback callback against
//! manual redirect URL pasting on stdin for headless setups (`docs/architecture/oauth.md`).

use std::convert::Infallible;
use std::io::{self, BufRead, IsTerminal};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use catmail_core::{OAuthGrant, SignIn};
use tokio::sync::mpsc;

use crate::output::{errln, printable, prompt};

/// Callback that launches a URL in the system browser.
type Opener = Box<dyn Fn(&str) -> io::Result<()> + Send>;

/// Interactive terminal session for OAuth login. Stdin is read on a dedicated thread so
/// cancelling a read when the browser callback wins does not discard the next line.
pub(crate) struct Console {
    lines: mpsc::UnboundedReceiver<String>,
    /// True when stdin is a terminal and interactive prompts are possible.
    interactive: bool,
    /// Launches the authorization URL in a browser.
    open: Opener,
}

impl Console {
    pub(crate) fn stdin() -> Self {
        let (send, lines) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            lines,
            interactive: io::stdin().is_terminal(),
            open: Box::new(open_browser),
        }
    }

    /// Opens the provider sign-in page and awaits either the loopback callback or a pasted
    /// redirect URL.
    pub(crate) async fn signed_in(&mut self, sign_in: SignIn) -> Result<OAuthGrant> {
        let url = sign_in.url();
        errln!(
            "Sign in to {} in the browser:\n\n  {url}\n",
            sign_in.provider().name()
        );
        if let Err(e) = (self.open)(url) {
            errln!("(couldn't open the browser: {e}; open the address yourself)");
        }
        errln!(
            "If the browser is on another machine, paste here the address it ends up on \
             (the page won't load there)."
        );
        // Feed pasted lines until `sign_in.paste` accepts one; `finish()` resolves either way.
        let pasting = async {
            while let Some(line) = self.lines.recv().await {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match sign_in.paste(line) {
                    Ok(()) => break,
                    Err(e) => errln!("{}; paste the whole address", printable(&e.to_string())),
                }
            }
            std::future::pending::<Infallible>().await
        };
        tokio::select! {
            grant = sign_in.finish() => Ok(grant?),
            never = pasting => match never {},
        }
    }

    /// Selects the sending address: returns `email` if given, otherwise selects from
    /// discovered provider addresses (prompting interactively when multiple exist).
    pub(crate) async fn send_as(
        &mut self,
        grant: &OAuthGrant,
        email: Option<String>,
    ) -> Result<String> {
        let found = grant.addresses();
        if let Some(email) = email {
            return Ok(email);
        }
        if !self.interactive || found.len() == 1 {
            let Some((first, others)) = found.split_first() else {
                bail!(
                    "no address {} sends as was found; give one with --email",
                    grant.username()
                );
            };
            if !others.is_empty() {
                errln!(
                    "Sending as {first}; it can send as {} too: choose with --email",
                    others.join(", ")
                );
            }
            return Ok(first.clone());
        }
        let question = if found.is_empty() {
            errln!("No address {} sends as was found.", grant.username());
            "Address to send as: ".to_owned()
        } else {
            errln!("It can send as:");
            for (n, address) in found.iter().enumerate() {
                errln!("  {}) {address}", n + 1);
            }
            format!(
                "Send as [1-{}, or another address; default 1]: ",
                found.len()
            )
        };
        loop {
            prompt(&question);
            let Some(line) = self.lines.recv().await else {
                bail!("no address to send as; give one with --email");
            };
            let line = line.trim();
            if let Some(chosen) = choose(found, line) {
                return Ok(chosen);
            }
            errln!("Not one of them, nor an address: {}", printable(line));
        }
    }
}

/// Interprets user input against `found`: 1-based index, empty for default first, or an
/// explicit address containing `@`.
fn choose(found: &[String], line: &str) -> Option<String> {
    if line.is_empty() {
        return found.first().cloned();
    }
    if let Ok(n) = line.parse::<usize>() {
        return found.get(n.checked_sub(1)?).cloned();
    }
    line.contains('@').then(|| line.to_owned())
}

/// Opens `url` with the OS launcher without adding a crate dependency.
fn open_browser(url: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    // Avoid `cmd /c start`, which interprets `&` in the URL query string.
    #[cfg(windows)]
    let mut command = Command::new("explorer");
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = Command::new("xdg-open");
    let mut child = command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Detach and reap in the background; the launcher may stay alive with the browser.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
impl Console {
    /// Test constructor reading lines from `lines` and recording opened URLs in `opened`.
    pub(crate) fn answering(
        lines: mpsc::UnboundedReceiver<String>,
        interactive: bool,
        opened: mpsc::UnboundedSender<String>,
    ) -> Self {
        Self {
            lines,
            interactive,
            open: Box::new(move |url| {
                let _ = opened.send(url.to_owned());
                Ok(())
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing() {
        let found = ["a@outlook.com".to_owned(), "b@outlook.com".to_owned()];
        assert_eq!(choose(&found, "").as_deref(), Some("a@outlook.com"));
        assert_eq!(choose(&found, "2").as_deref(), Some("b@outlook.com"));
        assert_eq!(choose(&found, "c@x.com").as_deref(), Some("c@x.com"));
        for wrong in ["0", "3", "x"] {
            assert_eq!(choose(&found, wrong), None, "{wrong}");
        }
        assert_eq!(choose(&[], ""), None, "nothing to default to");
    }
}
