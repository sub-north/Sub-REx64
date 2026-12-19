# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""Original optional-report checks, preserved even after this feature is retired."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from report import markdown_report

result = markdown_report("Cat cat DOG", title="Counts", limit=1)
assert result.startswith("# Counts\n\nWords: 3\nUnique words: 2\n")
assert "| cat | 2 | 66.7% |" in result
assert "1 additional unique words omitted." in result
assert markdown_report("").endswith("No words found.\n")
try:
    markdown_report("cat", limit=-1)
except ValueError as error:
    assert str(error) == "limit must be nonnegative"
else:
    raise AssertionError("negative limit should fail")
