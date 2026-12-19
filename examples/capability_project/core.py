# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""The retained workflow: count normalized words."""

from collections import Counter

from shared import words


def word_counts(text: str, minimum: int = 1) -> dict[str, int]:
    """Count words, then discard counts below the inclusive minimum."""
    counts = Counter(words(text))
    return {word: count for word, count in sorted(counts.items()) if count >= minimum}
