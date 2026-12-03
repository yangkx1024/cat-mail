#!/usr/bin/env python3
"""Print an AppStream <release> for a version, its description from release notes.

Usage: appstream-release.py <version> <date> < notes.md

The notes are a version's section of CHANGELOG.md. AppStream's markup is only
paragraphs, lists and, inside them, <em> and <code>, so the Markdown may use only what
maps to those: paragraphs, one level of `-`/`*`/`+` or numbered lists, `code`, *emphasis*
(**strong** is emphasis too) and links, of which the text is kept. Anything else
(headings, quotes, code blocks, nested lists, HTML) is an error, rather than markup that
GNOME Software would show as it is.
"""

import html
import re
import sys

BULLET = re.compile(r"[-*+] +(.*)")
NUMBER = re.compile(r"\d+[.)] +(.*)")
UNSUPPORTED = re.compile(r"(#{1,6}( |$)|>|```|~~~|\||<)")


def fail(line_number, line, why):
    sys.exit(f"error: release notes line {line_number}: {why}: {line.strip()}")


def blocks(lines):
    """The notes as (kind, items): kind "p", "ul" or "ol", items the text of each
    paragraph or list item, its lines joined."""
    result = []
    blank = True
    for number, line in enumerate(lines, 1):
        text = line.strip()
        if not text:
            blank = True
            continue
        indented = line[0] in " \t"
        if UNSUPPORTED.match(text):
            fail(number, line, "not something AppStream can show")
        bullet = BULLET.fullmatch(text)
        item = bullet or NUMBER.fullmatch(text)
        kind = "ul" if bullet else "ol"
        if item and indented:
            fail(number, line, "a nested list, which AppStream can't show")
        if item:
            if result and result[-1][0] == kind:
                result[-1][1].append(item.group(1))
            else:
                result.append((kind, [item.group(1)]))
        elif result and (not blank or (indented and result[-1][0] != "p")):
            # A line that goes on with the paragraph or item before it (an indented one
            # after a blank line still belongs to the item: AppStream has no paragraphs
            # inside one).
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
        part = re.sub(r"\*\*(.+?)\*\*", r"<em>\1</em>", part)
        part = re.sub(r"(?<![\w*])\*(?!\s)(.+?)(?<!\s)\*(?![\w*])", r"<em>\1</em>", part)
        part = re.sub(r"(?<!\w)_(?!\s)(.+?)(?<!\s)_(?!\w)", r"<em>\1</em>", part)
        out.append(part)
    return "".join(out)


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__.strip())
    version, date = sys.argv[1:]
    notes = blocks(sys.stdin.read().splitlines())
    if not notes:
        sys.exit("error: the release notes are empty")
    print(f'    <release version="{version}" date="{date}">')
    print("      <description>")
    for kind, items in notes:
        if kind == "p":
            print(f"        <p>{inline(items[0])}</p>")
            continue
        print(f"        <{kind}>")
        for item in items:
            print(f"          <li>{inline(item)}</li>")
        print(f"        </{kind}>")
    print("      </description>")
    print("    </release>")


main()
