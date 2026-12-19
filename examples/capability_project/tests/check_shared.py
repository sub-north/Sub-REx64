# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""Original shared-normalization checks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from shared import words

assert words("  CAT, dog!  ") == ["cat", "dog"]
assert words("Don't, DON'T") == ["don't", "don't"]
assert words("café résumé") == ["café", "résumé"]
assert words("___ ...") == []
