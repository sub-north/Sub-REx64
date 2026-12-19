# Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
# SPDX-License-Identifier: Apache-2.0

"""Original core checks; each script is one nanolize check group."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from core import word_counts

assert word_counts("Cat cat DOG") == {"cat": 2, "dog": 1}
assert word_counts("Cat cat DOG", minimum=2) == {"cat": 2}
assert word_counts("", minimum=1) == {}
assert word_counts("Don't don't stop") == {"don't": 2, "stop": 1}
