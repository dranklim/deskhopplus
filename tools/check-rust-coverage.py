#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (c) 2026 Derek Reynolds

"""Require complete Rust coverage after merging duplicate LLVM instances."""

from __future__ import annotations

import argparse
import json
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any


class CoverageError(Exception):
    pass


class Coverage:
    def __init__(self) -> None:
        self.lines: dict[tuple[str, int], bool] = {}
        self.regions: dict[tuple[str, int, int], bool] = {}
        self.functions: dict[str, tuple[int, int]] = {}
        self.files: set[str] = set()

    def add_report(self, report: dict[str, Any]) -> None:
        if report.get("type") != "llvm.coverage.json.export":
            raise CoverageError("input is not an LLVM coverage JSON export")
        data = report.get("data")
        if not isinstance(data, list) or not data:
            raise CoverageError("coverage export has no data entries")

        for unit in data:
            files = unit.get("files")
            if not isinstance(files, list):
                raise CoverageError("coverage export has no files array")
            for entry in files:
                filename = str(Path(entry["filename"]).resolve())
                self.files.add(filename)
                functions = entry["summary"]["functions"]
                count = int(functions["count"])
                covered = int(functions["covered"])
                previous = self.functions.get(filename, (0, 0))
                self.functions[filename] = (
                    max(previous[0], count),
                    max(previous[1], covered),
                )

                for segment in entry["segments"]:
                    line, column, hit_count, has_count, is_region, _gap = segment
                    if not has_count:
                        continue
                    line_key = (filename, int(line))
                    self.lines[line_key] = self.lines.get(line_key, False) or hit_count > 0
                    if is_region:
                        region_key = (filename, int(line), int(column))
                        self.regions[region_key] = (
                            self.regions.get(region_key, False) or hit_count > 0
                        )

    def totals(self) -> dict[str, tuple[int, int]]:
        function_count = sum(count for count, _covered in self.functions.values())
        function_covered = sum(
            covered for _count, covered in self.functions.values()
        )
        return {
            "functions": (function_count, function_covered),
            "lines": (len(self.lines), sum(self.lines.values())),
            "regions": (len(self.regions), sum(self.regions.values())),
        }

    def failures(self) -> list[str]:
        problems: list[str] = []
        for metric, (count, covered) in self.totals().items():
            if count != covered:
                problems.append(f"{metric}: {covered}/{count} covered")

        uncovered_lines: dict[str, list[int]] = defaultdict(list)
        for (filename, line), covered in self.lines.items():
            if not covered:
                uncovered_lines[filename].append(line)
        for filename, lines in sorted(uncovered_lines.items()):
            rendered = ", ".join(str(line) for line in sorted(set(lines)))
            problems.append(f"{filename}: uncovered lines {rendered}")

        uncovered_regions: dict[str, list[tuple[int, int]]] = defaultdict(list)
        for (filename, line, column), covered in self.regions.items():
            if not covered:
                uncovered_regions[filename].append((line, column))
        for filename, regions in sorted(uncovered_regions.items()):
            rendered = ", ".join(
                f"{line}:{column}" for line, column in sorted(set(regions))
            )
            problems.append(f"{filename}: uncovered regions {rendered}")
        return problems

    def require_all_sources(self, source_root: Path) -> None:
        expected = {
            str(path.resolve())
            for path in source_root.glob("**/*.rs")
            if path.is_file() and "fn " in path.read_text(encoding="utf-8")
        }
        missing = sorted(expected - self.files)
        if missing:
            raise CoverageError(
                "source files absent from all coverage exports:\n"
                + "\n".join(f"  {filename}" for filename in missing)
            )


def load_report(path: Path) -> dict[str, Any]:
    with path.open(encoding="utf-8") as handle:
        value = json.load(handle)
    if not isinstance(value, dict):
        raise CoverageError(f"{path}: coverage export is not a JSON object")
    return value


def check_independent(reports: list[dict[str, Any]]) -> list[str]:
    failures: list[str] = []
    for index, report in enumerate(reports, start=1):
        coverage = Coverage()
        coverage.add_report(report)
        problems = coverage.failures()
        if problems:
            failures.append(f"coverage export {index}:")
            failures.extend(f"  {problem}" for problem in problems)
    return failures


def format_totals(name: str, coverage: Coverage) -> str:
    totals = coverage.totals()
    rendered = " ".join(
        f"{metric}={covered}/{count}"
        for metric, (count, covered) in totals.items()
    )
    return f"{name}: {rendered}"


def run(paths: list[Path], source_root: Path | None) -> int:
    reports = [load_report(path) for path in paths]
    failures = check_independent(reports)
    combined = Coverage()
    for report in reports:
        combined.add_report(report)
    failures.extend(combined.failures())
    if source_root is not None:
        try:
            combined.require_all_sources(source_root)
        except CoverageError as error:
            failures.append(str(error))

    print(format_totals("combined", combined))
    if failures:
        print("\ncoverage gate failed:", file=sys.stderr)
        for problem in failures:
            print(f"  {problem}", file=sys.stderr)
        return 1
    return 0


def self_test() -> None:
    covered = {
        "type": "llvm.coverage.json.export",
        "data": [
            {
                "files": [
                    {
                        "filename": "/fixture/source.rs",
                        "segments": [
                            [1, 1, 0, True, True, False],
                            [2, 1, 3, True, True, False],
                            [3, 1, 2, True, False, False],
                        ],
                        "summary": {"functions": {"count": 1, "covered": 1}},
                    }
                ]
            }
        ],
    }
    partial = {
        "type": "llvm.coverage.json.export",
        "data": [
            {
                "files": [
                    {
                        "filename": "/fixture/source.rs",
                        "segments": [
                            [1, 1, 2, True, True, False],
                            [2, 1, 0, True, True, False],
                            [3, 1, 0, True, False, False],
                        ],
                        "summary": {"functions": {"count": 1, "covered": 1}},
                    }
                ]
            }
        ],
    }

    coverage = Coverage()
    coverage.add_report(partial)
    coverage.add_report(covered)
    if coverage.failures():
        raise CoverageError("source-coordinate union did not merge coverage")

    uncovered = Coverage()
    uncovered.add_report(partial)
    if not any("lines" in problem for problem in uncovered.failures()):
        raise CoverageError("the gate did not report an uncovered line")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs="*", type=Path)
    parser.add_argument("--source-root", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        if args.reports or args.source_root:
            parser.error("--self-test cannot be combined with reports")
        self_test()
        print("coverage checker self-test passed")
        return 0
    if not args.reports:
        parser.error("at least one coverage JSON report is required")
    try:
        return run(args.reports, args.source_root)
    except (CoverageError, OSError, json.JSONDecodeError) as error:
        print(f"coverage gate failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
