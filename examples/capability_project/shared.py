# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""Normalization shared by counting and optional report output."""

import re


def words(text: str) -> list[str]:
    """Return Unicode words in source order, preserving apostrophes inside words."""
    return re.findall(r"[^\W_]+(?:'[^\W_]+)*", text.casefold())
