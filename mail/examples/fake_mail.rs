//! A fake of iCloud Mail's web services with a made-up mailbox, for the window's QA scripts (bin/qa) and the pictures
//! they take: `tests/support`'s fake, which the command's tests run on, seeded with a week of mail.
//! Every name, address and word in it is made up.
//!
//!   cargo run -p icloud-mail --example fake_mail [ADDRESS]
//!
//! It prints `Fake iCloud Mail on <url>` once it listens (`ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=<url>`
//! points the window at it), then a line for each message sent (`sent: <subject> to <addresses>`), draft saved
//! (`draft saved: <subject>`) and thread moved (`moved: <subject> to <mailbox>`), for a script's `.after` to read.

#[allow(dead_code)]
#[path = "../tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use support::FMessage;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const ME: &str = "Ann Example <ann@icloud.com>";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// A message: `ago` milliseconds back from now, read or not.
fn mail(uid: u32, folder: &str, thread: &str, from: &str, subject: &str, ago: i64, text: &str) -> FMessage {
    let mut m = FMessage::new(&uid.to_string(), folder, thread, from, subject, now() - ago);
    m.text = text.to_string();
    m
}

fn mailbox() -> Vec<FMessage> {
    let mut list = Vec::new();
    // A conversation: Maya asks, you answer from Sent, she answers with the itinerary attached.
    let maya = "Maya Lindqvist <maya@example.com>";
    let mut ask = mail(
        101,
        "INBOX",
        "t-ferry",
        maya,
        "Ferry to the islands on Saturday",
        26 * HOUR,
        "Hi Ann,\n\nShall we take the 9:10 ferry on Saturday? The 11:40 is the only other one, and it gets in after lunch.\n\nMaya",
    );
    ask.message_id = "<ferry-1@example.com>".into();
    list.push(ask);
    let mut answer = mail(
        102,
        "Sent Messages",
        "t-ferry",
        ME,
        "Re: Ferry to the islands on Saturday",
        25 * HOUR,
        "The 9:10 it is. I'll bring the thermos.\n\nOn Friday, Maya Lindqvist wrote:\n> Shall we take the 9:10 ferry on Saturday?",
    );
    answer.to = vec![maya.into()];
    list.push(answer);
    let mut itinerary = mail(
        103,
        "INBOX",
        "t-ferry",
        maya,
        "Re: Ferry to the islands on Saturday",
        40 * MINUTE,
        "Perfect. Tickets are booked, the itinerary is attached: we are back on the 18:05.\n\nSee you at the pier at a quarter to nine.\n\nMaya",
    );
    itinerary.seen = false;
    itinerary.attachment = Some((
        "3".into(),
        "itinerary.pdf".into(),
        "application/pdf".into(),
        b"%PDF-1.4 made-up itinerary".to_vec(),
    ));
    list.push(itinerary);

    // A designed newsletter, with a picture from the web that stays blocked until asked for.
    let mut news = mail(
        104,
        "INBOX",
        "t-garden",
        "Northside Community Garden <hello@garden.example.org>",
        "December at the garden: seed swap and winter beds",
        3 * HOUR,
        "December at the garden. Seed swap on the 14th, winter beds open for sign-up.",
    );
    news.seen = false;
    news.html = Some(
        r#"<table width="100%" cellpadding="0" cellspacing="0" style="font-family:Georgia,serif"><tr><td style="background:#2f5d3a;color:#ffffff;padding:22px 26px"><h1 style="margin:0;font-size:24px">Northside Community Garden</h1><p style="margin:6px 0 0">December newsletter</p></td></tr><tr><td style="padding:20px 26px;color:#1f2328"><img src="https://garden.example.org/pixel.gif" width="1" height="1"><h2 style="margin:0 0 8px;font-size:18px">Seed swap, Sunday the 14th</h2><p style="line-height:1.6">Bring what you saved from the summer: beans, tomatoes, marigolds. Tea and soup from noon in the shed.</p><h2 style="margin:18px 0 8px;font-size:18px">Winter beds</h2><p style="line-height:1.6">Six raised beds are free until March. Garlic and broad beans go in now.</p><p><a href="https://garden.example.org/beds" style="background:#2f5d3a;color:#fff;padding:8px 14px;text-decoration:none;border-radius:4px">Sign up for a bed</a></p></td></tr></table>"#
            .into(),
    );
    list.push(news);

    list.push(mail(
        105,
        "INBOX",
        "t-dentist",
        "Harbour Dental <reception@harbourdental.example>",
        "Reminder: check-up on Thursday at 10:30",
        5 * HOUR,
        "This is a reminder of your check-up on Thursday at 10:30 with Dr. Okafor.\n\nReply to this message to move it.",
    ));
    let mut photos = mail(
        106,
        "INBOX",
        "t-photos",
        "Tom Becker <tom@example.net>",
        "Photos from the lake",
        2 * DAY,
        "Here are the ones from the jetty. The light at six was something else.\n\nTom",
    );
    photos.attachment = Some((
        "3".into(),
        "jetty.jpg".into(),
        "image/jpeg".into(),
        vec![0xff, 0xd8, 0xff, 0xd9],
    ));
    list.push(photos);
    list.push(mail(
        107,
        "INBOX",
        "t-book",
        "Lena Ortiz <lena@example.org>",
        "Book club: January pick",
        3 * DAY,
        "We voted, and it is The Remains of the Day. First Tuesday of January, at mine.\n\nLena",
    ));
    list.push(mail(
        108,
        "INBOX",
        "t-invoice",
        "Studio Pine <billing@studiopine.example>",
        "Invoice 2026-118 for November",
        5 * DAY,
        "Please find the November invoice attached. Thank you for your business.",
    ));
    list.push(mail(
        109,
        "INBOX",
        "t-library",
        "City Library <noreply@library.example>",
        "Your hold is ready to collect",
        6 * DAY,
        "The book you put on hold is waiting at the front desk until the 12th.",
    ));

    // The Archive, and mail you sent.
    list.push(mail(
        110,
        "Archive",
        "t-train",
        "Rail Tickets <tickets@rail.example>",
        "Your tickets: Oslo to Bergen",
        12 * DAY,
        "Seat 42, coach 3. Departure 08:25.",
    ));
    list.push(mail(
        111,
        "Archive",
        "t-recipe",
        "Maya Lindqvist <maya@example.com>",
        "The cardamom bun recipe",
        20 * DAY,
        "As promised: the dough rests overnight.",
    ));
    let mut sent = mail(
        112,
        "Sent Messages",
        "t-plumber",
        ME,
        "Kitchen tap",
        4 * DAY,
        "Hello, the kitchen tap drips again. Would Wednesday morning suit you?",
    );
    sent.to = vec!["Ola Plumbing <ola@plumbing.example>".into()];
    list.push(sent);

    // A draft waiting in Drafts.
    let mut draft = mail(
        113,
        "Drafts",
        "t-draft-1",
        ME,
        "Thank-you note for the dinner",
        8 * HOUR,
        "Dear Lena,\n\nThank you for a lovely evening.",
    );
    draft.to = vec!["Lena Ortiz <lena@example.org>".into()];
    list.push(draft);
    list
}

fn main() {
    let fake = support::icloud_mail(mailbox());
    fake.state.lock().unwrap().account["fullName"] = "Ann Example".into();
    println!("Fake iCloud Mail on {}", fake.url);
    let _ = std::io::stdout().flush();
    // What the window did, as it reaches the fake: a line each, for the scripts to check afterwards.
    let (mut sent, mut drafts, mut seen) = (0, 0, 0);
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let st = fake.state.lock().unwrap();
        for s in &st.sent[sent..] {
            let to: Vec<&str> = s["to"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .collect();
            println!("sent: {} to {}", s["subject"].as_str().unwrap_or(""), to.join(", "));
        }
        for d in &st.drafts[drafts..] {
            println!("draft saved: {}", d["subject"].as_str().unwrap_or(""));
        }
        for r in st.log[seen..].iter().filter(|r| r.path.ends_with("/thread/move")) {
            let ids: Vec<&str> = r.body["threadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .collect();
            for id in ids {
                let subject = st
                    .messages
                    .iter()
                    .find(|m| m.thread == id)
                    .map_or("", |m| m.subject.as_str());
                println!("moved: {subject} to {}", r.body["destFolder"].as_str().unwrap_or(""));
            }
        }
        (sent, drafts, seen) = (st.sent.len(), st.drafts.len(), st.log.len());
        let _ = std::io::stdout().flush();
    }
}
