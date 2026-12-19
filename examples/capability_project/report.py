# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""Optional Markdown reporting; the word-count workflow does not import this module."""

from collections import Counter

from shared import words


def markdown_report(text: str, title: str = "Word report", limit: int = 10) -> str:
    """Render a summary and frequency table, with deterministic tie ordering."""
    if limit < 0:
        raise ValueError("limit must be nonnegative")
    tokens = words(text)
    counts = Counter(tokens)
    ranked = sorted(counts.items(), key=lambda item: (-item[1], item[0]))
    displayed = ranked[:limit]
    total = len(tokens)
    unique = len(counts)
    lines = [
        f"# {title}",
        "",
        f"Words: {total}",
        f"Unique words: {unique}",
        "",
        "| Word | Count | Share |",
        "| --- | ---: | ---: |",
    ]
    for word, count in displayed:
        share = 100 * count / total
        lines.append(f"| {word} | {count} | {share:.1f}% |")
    if not tokens:
        lines.extend(["", "No words found."])
    elif len(displayed) < unique:
        omitted = unique - len(displayed)
        lines.extend(["", f"{omitted} additional unique words omitted."])
    return "\n".join(lines) + "\n"
