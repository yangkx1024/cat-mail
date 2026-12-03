#!/usr/bin/env python3
"""The release notes in CHANGELOG.md: checked, released and written into the metainfo.

  release-notes.py check <version>          every section converts, the newest release
                                            is <version>
  release-notes.py release <version> <date> move what Unreleased says under the version
                                            (in place) and print it
  release-notes.py latest                   print the newest release's version
  release-notes.py metainfo <file>          print the AppStream metainfo <file> with its
                                            <releases/> filled in from the changelog

The notes are written once, under `## Unreleased`, for the GitHub release, the update
feeds and the Flatpak's metainfo, which GNOME Software shows. AppStream's markup is only
paragraphs and lists, with <em> and <code> inside them, so the Markdown may use only what
maps to those: paragraphs, `- ` lists one level deep, `code`, *emphasis* (**strong** is
emphasis too) and links, of which the text is kept. Anything else is an error, rather than
Markdown that GNOME Software would show as it is.
"""

import html
import re
import sys
from pathlib import Path

CHANGELOG = Path(__file__).resolve().parent.parent / "CHANGELOG.md"
UNRELEASED = "## Unreleased"
RELEASE = re.compile(r"## (\d+\.\d+\.\d+) - (\d{4}-\d{2}-\d{2})")
ITEM = re.compile(r"- +(.*)")
UNSUPPORTED = re.compile(r"(#{1,6}( |$)|>|```|~~~|\||<|[*+] |\d+[.)] )")


def die(why):
    sys.exit(f"error: {CHANGELOG.name}: {why}")


def sections(lines):
    """The changelog's sections: (heading, line number, lines), in order."""
    result = []
    for number, line in enumerate(lines, 1):
        if line.startswith("## "):
            result.append((line, number, []))
        elif result:
            result[-1][2].append(line)
    if not result or result[0][0] != UNRELEASED:
        die(f"the first section isn't {UNRELEASED}")
    versions = []
    for heading, number, _ in result[1:]:
        release = RELEASE.fullmatch(heading)
        if not release:
            die(f"line {number}: not `## <version> - <date>`: {heading}")
        versions.append(tuple(map(int, release[1].split("."))))
    if versions != sorted(versions, reverse=True) or len(set(versions)) < len(versions):
        die("the releases aren't newest first, each once")
    return result


def blocks(first, lines):
    """A section's notes as (kind, items): kind "p" or "ul", items the text of each
    paragraph or list item, its lines joined."""
    result = []
    blank = True
    for number, line in enumerate(lines, first):
        text = line.strip()
        if not text:
            blank = True
            continue
        item = ITEM.fullmatch(text)
        if UNSUPPORTED.match(text) or (line[0] in " \t" and (item or blank)):
            die(f"line {number}: AppStream can't show this: {text}")
        if item and result and result[-1][0] == "ul":
            result[-1][1].append(item[1])
        elif item:
            result.append(("ul", [item[1]]))
        elif result and not blank:
            result[-1][1][-1] += " " + text
        else:
            result.append(("p", [text]))
        blank = False
    return result


def inline(text):
    """AppStream's inline markup for a paragraph's or item's Markdown."""
    out = []
    # Between backticks is code, kept as it is; the rest takes links and emphasis.
    for i, part in enumerate(re.split(r"`([^`]*)`", text)):
        part = html.escape(part, quote=False)
        if i % 2:
            out.append(f"<code>{part}</code>")
            continue
        part = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", part)
        part = re.sub(
            r"(?<!\w)(\*\*|\*|_)(?!\s)(.+?)(?<!\s)\1(?!\w)", r"<em>\2</em>", part
        )
        out.append(part)
    return "".join(out)


def release_xml(heading, first, lines):
    version, date = RELEASE.fullmatch(heading).groups()
    out = [f'    <release version="{version}" date="{date}">', "      <description>"]
    for kind, items in blocks(first, lines):
        if kind == "p":
            out.append(f"        <p>{inline(items[0])}</p>")
            continue
        out.append("        <ul>")
        out += [f"          <li>{inline(item)}</li>" for item in items]
        out.append("        </ul>")
    return out + ["      </description>", "    </release>"]


def notes(lines):
    """A section's Markdown, without the blank lines around it."""
    return "\n".join(lines).strip("\n")


def main(command, *args):
    lines = CHANGELOG.read_text().splitlines()
    parsed = sections(lines)
    for heading, number, body in parsed:
        blocks(number + 1, body)
        if heading != UNRELEASED and not notes(body):
            die(f"line {number}: {heading} says nothing")
    latest = RELEASE.fullmatch(parsed[1][0])[1] if len(parsed) > 1 else None

    if command == "check" and len(args) == 1:
        if latest != args[0]:
            die(f"the newest release is {latest or 'none'}, not {args[0]}")
    elif command == "release" and len(args) == 2:
        version, date = args
        unreleased = notes(parsed[0][2])
        if not unreleased:
            die(f"nothing under {UNRELEASED}: write the release notes there")
        if not RELEASE.fullmatch(f"## {version} - {date}"):
            die(f"{version} - {date} isn't a version and a date")
        at = parsed[0][1]
        lines[at - 1 : at] = [UNRELEASED, "", f"## {version} - {date}"]
        sections(lines)
        CHANGELOG.write_text("\n".join(lines) + "\n")
        print(unreleased)
    elif command == "latest" and not args:
        print(latest or "")
    elif command == "metainfo" and len(args) == 1:
        releases = ["  <releases>"]
        for heading, number, body in parsed[1:]:
            releases += release_xml(heading, number + 1, body)
        releases.append("  </releases>")
        metainfo = (
            Path(args[0]).read_text().replace("  <releases/>", "\n".join(releases))
        )
        if "<releases>" not in metainfo:
            die(f"{args[0]} has no <releases/> to fill in")
        print(metainfo, end="")
    else:
        sys.exit(__doc__.strip())


main(*sys.argv[1:] or ["help"])
