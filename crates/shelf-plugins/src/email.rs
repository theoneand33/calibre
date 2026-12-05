//! Emails books as attachments: to a Kindle's Send-to-Kindle address, or anywhere else.

use anyhow::{Context, Result, bail};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, MultiPart, SinglePart};
use lettre::transport::smtp::SmtpTransport;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, Transport};
use shelf_core::plugin::{BookAction, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{BookId, Library};

use crate::devices::book_file_name;

pub struct Email;

static MANIFEST: Manifest = Manifest {
    id: "email",
    name: "Email books",
    description: "Emails books as attachments, such as to your Kindle's Send-to-Kindle address (add the sender to Amazon's approved list). The password is stored in the library database.",
    settings: &[
        SettingSpec { key: "to", label: "Send to (such as name@kindle.com)", default: "" },
        SettingSpec { key: "from", label: "From address", default: "" },
        SettingSpec { key: "smtp_host", label: "SMTP server", default: "" },
        SettingSpec { key: "smtp_port", label: "SMTP port", default: "587" },
        SettingSpec { key: "security", label: "Security: starttls, tls or none", default: "starttls" },
        SettingSpec { key: "username", label: "SMTP username", default: "" },
        SettingSpec { key: "password", label: "SMTP password", default: "" },
        SettingSpec { key: "formats", label: "Formats to send, best first", default: "epub,pdf,txt" },
    ],
};

impl Plugin for Email {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn book_action(&self) -> Option<&dyn BookAction> {
        Some(self)
    }
}

impl BookAction for Email {
    fn label(&self) -> &'static str {
        "Email"
    }

    fn run(&self, lib: &mut Library, books: &[BookId], s: &Settings) -> Result<String> {
        for key in ["to", "from", "smtp_host"] {
            if s.get(key).trim().is_empty() {
                bail!("set the email plugin's {key:?} setting first");
            }
        }
        let mailer = mailer(s)?;
        let formats: Vec<&str> = s.get("formats").split(',').map(str::trim).collect();
        let mut sent = 0;
        let mut skipped = Vec::new();
        for &id in books {
            let book = lib.book(id)?;
            let Some(ext) = formats.iter().find(|f| book.has_format(f)) else {
                skipped.push(book.meta.title.clone());
                continue;
            };
            let name = book_file_name(&book, ext);
            let body = std::fs::read(lib.format_path(id, ext)?)?;
            let message = Message::builder()
                .from(s.get("from").trim().parse().context("bad from address")?)
                .to(s.get("to").trim().parse().context("bad to address")?)
                .subject(&book.meta.title)
                .multipart(
                    MultiPart::mixed()
                        .singlepart(SinglePart::plain(format!("{name}, sent from Shelf.")))
                        .singlepart(Attachment::new(name).body(body, ContentType::parse(mime(ext))?)),
                )?;
            mailer.send(&message).with_context(|| format!("sending {:?}", book.meta.title))?;
            sent += 1;
        }
        if sent == 0 && !skipped.is_empty() {
            bail!("none of the formats {} in: {}", s.get("formats"), skipped.join(", "));
        }
        let mut msg = format!("Emailed {sent} book(s) to {}", s.get("to").trim());
        if !skipped.is_empty() {
            msg.push_str(&format!("; skipped {} without a format to send", skipped.len()));
        }
        Ok(msg)
    }
}

fn mailer(s: &Settings) -> Result<SmtpTransport> {
    let host = s.get("smtp_host").trim();
    let port: u16 = s.get("smtp_port").trim().parse().context("SMTP port must be a number")?;
    let builder = match s.get("security").trim() {
        "tls" => SmtpTransport::relay(host)?,
        "starttls" => SmtpTransport::starttls_relay(host)?,
        // For a relay on a trusted network only.
        "none" => SmtpTransport::builder_dangerous(host),
        other => bail!("security must be starttls, tls or none, not {other:?}"),
    };
    let mut builder = builder.port(port);
    if !s.get("username").trim().is_empty() {
        builder = builder.credentials(Credentials::new(s.get("username").trim().into(), s.get("password").into()));
    }
    Ok(builder.build())
}

fn mime(ext: &str) -> &'static str {
    match ext {
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        "txt" => "text/plain; charset=utf-8",
        "mobi" | "azw3" => "application/x-mobipocket-ebook",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use shelf_core::Library;

    /// Accept one SMTP session and return the message it delivered.
    fn fake_smtp() -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut lines = BufReader::new(stream);
            out.write_all(b"220 fake ready\r\n").unwrap();
            let mut message = String::new();
            let mut line = String::new();
            while lines.read_line(&mut line).unwrap() > 0 {
                let cmd = line.to_ascii_uppercase();
                let reply: &[u8] = if cmd.starts_with("DATA") {
                    out.write_all(b"354 go on\r\n").unwrap();
                    let mut body = String::new();
                    while body != ".\r\n" {
                        body.clear();
                        lines.read_line(&mut body).unwrap();
                        message.push_str(&body);
                    }
                    b"250 queued\r\n"
                } else if cmd.starts_with("QUIT") {
                    out.write_all(b"221 bye\r\n").unwrap();
                    break;
                } else {
                    b"250 ok\r\n"
                };
                out.write_all(reply).unwrap();
                line.clear();
            }
            message
        });
        (port, handle)
    }

    #[test]
    fn emails_the_preferred_format_as_an_attachment() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Notes - Ann.txt");
        std::fs::write(&file, "plain words").unwrap();
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &file).unwrap();
        plugins.set_enabled(&lib, "email", true).unwrap();
        let err = plugins.run_action(&mut lib, "email", &[id]).unwrap_err();
        assert_eq!(err.to_string(), "set the email plugin's \"to\" setting first");

        let (port, server) = fake_smtp();
        for (k, v) in [("to", "me@kindle.example"), ("from", "shelf@example.org"), ("smtp_host", "127.0.0.1"), ("security", "none")] {
            plugins.set_setting(&lib, "email", k, v).unwrap();
        }
        plugins.set_setting(&lib, "email", "smtp_port", &port.to_string()).unwrap();
        assert_eq!(plugins.run_action(&mut lib, "email", &[id]).unwrap(), "Emailed 1 book(s) to me@kindle.example");
        let message = server.join().unwrap();
        assert!(message.contains("To: me@kindle.example"), "{message}");
        assert!(message.contains("Subject: Notes"));
        assert!(message.contains("filename=\"Notes - Ann.txt\""));
    }
}
