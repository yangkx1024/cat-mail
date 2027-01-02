"""The sample mail of one language, as the JSON spec the `sample-servers` example serves.

The text is in samples.json. Every address is on a reserved example domain, and nothing in
the mail claims numbers about catmail: the screenshot shows the app, not a benchmark.

usage: spec.py LOCALE OUT_FILE
"""
import base64
import json
import os
import re
import sys
from datetime import datetime, timedelta
from email.message import EmailMessage
from email.policy import SMTP
from email.utils import format_datetime

SAMPLES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "samples.json")
GMAIL, STUDIO = "sam@example.com", "sam@studio.example"
PASSWORD = "sample"
SENDERS = [
    "jordan@studio.example", "ci@studio.example", "casey@example.net", "orders@paperco.example",
    "riley@foundry.example", "avery@typeset.example", "digest@newsletter.example",
]
# One row of the list each, newest first:
# (account, minutes ago, flags, Gmail labels beyond the inbox, attachment)
PLAN = [
    ("gmail", 7, [], [1], "checklist"),
    ("standard", 62, [], [], None),
    ("gmail", 150, ["\\Seen", "\\Flagged"], [], "map"),
    ("gmail", 60 * 26, ["\\Seen"], [2], None),
    ("standard", 60 * 29, ["\\Seen"], [], None),
    ("gmail", 60 * 50, ["\\Seen"], [0], None),
    ("standard", 60 * 75, ["\\Seen"], [], None),
]
# The earlier mail of a conversation, by the row of its newest message: (minutes ago, from
# me?) for each, oldest first. Their texts are the language's `threads`, in this order.
THREADS = {
    0: [(200, False), (95, True)],
    2: [(60 * 30, False), (60 * 28, True), (60 * 27, False)],
}


def locales():
    with open(SAMPLES, encoding="utf-8") as f:
        return list(json.load(f))


def mutf7(s):
    """IMAP's modified UTF-7 (RFC 3501 5.1.3), for mailbox and label names."""
    out, run = [], []

    def flush():
        if run:
            b = base64.b64encode("".join(run).encode("utf-16-be")).decode().rstrip("=")
            out.append("&" + b.replace("/", ",") + "-")
            run.clear()

    for ch in s:
        if 0x20 <= ord(ch) <= 0x7E:
            flush()
            out.append("&-" if ch == "&" else ch)
        else:
            run.append(ch)
    flush()
    return "".join(out)


def entry(raw, mailbox, flags, when, labels=(), thread=None):
    return {
        "raw": base64.b64encode(raw).decode(),
        "thread": thread,
        "mailbox": mailbox,
        "flags": flags,
        "labels": list(labels),
        "internal_date": when.strftime("%d-%b-%Y %H:%M:%S %z"),
    }


def build_spec(locale, now=None):
    """The spec of `locale`. The mail is dated back from `now`."""
    with open(SAMPLES, encoding="utf-8") as f:
        t = json.load(f)[locale]
    now = now or datetime.now().astimezone()
    texts = dict(zip(THREADS, t["threads"]))

    def refs(m, i, n):
        ids = [f"<sample-{i}-{k}@example.com>" for k in range(n)]
        if ids:
            m["In-Reply-To"] = ids[-1]
            m["References"] = " ".join(ids)

    def earlier(i, k):
        ago, mine = THREADS[i][k]
        when = now - timedelta(minutes=ago)
        me, other = f'"{t["me"]}" <{GMAIL}>', f'"{t["names"][i]}" <{SENDERS[i]}>'
        m = EmailMessage(policy=SMTP)
        m["From"], m["To"] = (me, other) if mine else (other, me)
        m["Subject"] = ("Re: " if k else "") + t["subjects"][i]
        m["Date"] = format_datetime(when)
        m["Message-ID"] = f"<sample-{i}-{k}@example.com>"
        refs(m, i, k)
        m.set_content(texts[i][k])
        labels = ["\\Sent"] if mine else ["\\Inbox"]
        labels += [mutf7(t["labels"][l]) for l in PLAN[i][3]]
        return ago, entry(m.as_bytes(), "[Gmail]/All Mail", ["\\Seen"], when, labels, i + 1)

    def newest(i, to, when):
        m = EmailMessage(policy=SMTP)
        m["From"] = f'"{t["names"][i]}" <{SENDERS[i]}>'
        m["To"] = f'"{t["me"]}" <{to}>'
        m["Subject"] = ("Re: " if i in THREADS else "") + t["subjects"][i]
        m["Date"] = format_datetime(when)
        m["Message-ID"] = f"<sample-{i}@example.com>"
        if i in THREADS:
            refs(m, i, len(THREADS[i]))
        if i == 0:
            text = t["html"].replace("<li>", "- ").replace("</p>", "\n\n")
            m.set_content(re.sub(r"<[^>]+>", "", text))
            m.add_alternative(t["html"], subtype="html")
        else:
            m.set_content(t["texts"][i])
        return m

    std_msgs = []
    gmail_timed = [earlier(i, k) for i in THREADS for k in range(len(THREADS[i]))]
    # Oldest first, so UIDs grow with time as they do on a real server.
    for i in reversed(range(len(PLAN))):
        account, ago, flags, labels, attach = PLAN[i]
        when = now - timedelta(minutes=ago)
        m = newest(i, GMAIL if account == "gmail" else STUDIO, when)
        if attach == "checklist":
            m.add_attachment(t["checklist"].encode(), maintype="text", subtype="markdown",
                             filename="release-checklist.md")
        elif attach == "map":
            m.add_attachment(b"%PDF-1.4\n%sample\n" + b"0" * 180_000, maintype="application",
                             subtype="pdf", filename="kyoto-map.pdf")
        raw = m.as_bytes()
        if account == "gmail":
            gm = ["\\Inbox"] + [mutf7(t["labels"][l]) for l in labels]
            # Gmail's conversations are the server's: the mail of one shares a thread.
            gmail_timed.append((ago, entry(raw, "[Gmail]/All Mail", flags, when, gm, i + 1)))
        else:
            std_msgs.append(entry(raw, "INBOX", flags, when))
    gmail_msgs = [e for _, e in sorted(gmail_timed, key=lambda timed: -timed[0])]

    drafted = now - timedelta(minutes=30)
    d = EmailMessage(policy=SMTP)
    d["From"] = f'"{t["me"]}" <{STUDIO}>'
    d["To"] = f'"{t["names"][0]}" <{SENDERS[0]}>'
    d["Subject"] = t["draft"]["subject"]
    d["Date"] = format_datetime(drafted)
    d["Message-ID"] = "<sample-draft@studio.example>"
    d.set_content(t["draft"]["text"])
    std_msgs.append(entry(d.as_bytes(), "Drafts", ["\\Draft", "\\Seen"], drafted))

    return {
        "me": t["me"],
        "gmail": {
            "user": GMAIL,
            "password": PASSWORD,
            "mailboxes": [{"name": mutf7(l)} for l in t["labels"]],
            "messages": gmail_msgs,
        },
        "standard": {
            "user": STUDIO,
            "password": PASSWORD,
            "mailboxes": [
                {"name": "Drafts", "attribute": "\\Drafts"},
                {"name": "Sent", "attribute": "\\Sent"},
                {"name": "Archive", "attribute": "\\Archive"},
                {"name": "Trash", "attribute": "\\Trash"},
            ],
            "messages": std_msgs,
        },
    }


if __name__ == "__main__":
    with open(sys.argv[2], "w") as f:
        json.dump(build_spec(sys.argv[1]), f)
