import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  type Diagnostic,
  type Fix,
  buildCliArgs,
  mapSeverity,
  parseLintOutput,
  selectNonOverlappingFixes,
  toZeroBasedRange,
} from "./protocol";

function makeDiagnostic(overrides: Partial<Diagnostic> = {}): Diagnostic {
  return {
    rule_id: "no-todo",
    severity: "warning",
    message: "found x",
    span: { start: 4, end: 5 },
    position: {
      start: { line: 1, column: 3, utf16Column: 3 },
      end: { line: 1, column: 4, utf16Column: 4 },
    },
    fixes: [
      {
        span: { start: 4, end: 5 },
        position: {
          start: { line: 1, column: 3, utf16Column: 3 },
          end: { line: 1, column: 4, utf16Column: 4 },
        },
        replacement: "y",
      },
    ],
    ...overrides,
  };
}

function makeFix(start: number, end: number, replacement: string): Fix {
  return {
    span: { start, end },
    position: {
      start: { line: 1, column: start + 1, utf16Column: start + 1 },
      end: { line: 1, column: end + 1, utf16Column: end + 1 },
    },
    replacement,
  };
}

describe("parseLintOutput", () => {
  it("parses the documented JSON contract", () => {
    const stdout = JSON.stringify([
      {
        path: "doc.md",
        diagnostics: [
          {
            rule_id: "no-todo",
            severity: "warning",
            message: "found x",
            span: { start: 4, end: 5 },
            position: {
              start: { line: 1, column: 3, utf16Column: 3 },
              end: { line: 1, column: 4, utf16Column: 4 },
            },
            fixes: [
              {
                span: { start: 4, end: 5 },
                position: {
                  start: { line: 1, column: 3, utf16Column: 3 },
                  end: { line: 1, column: 4, utf16Column: 4 },
                },
                replacement: "y",
              },
            ],
          },
        ],
      },
    ]);

    const reports = parseLintOutput(stdout);
    assert.equal(reports.length, 1);
    assert.equal(reports[0]?.path, "doc.md");
    assert.deepEqual(reports[0]?.diagnostics, [makeDiagnostic()]);
  });

  it("parses empty diagnostics and empty reports", () => {
    assert.deepEqual(parseLintOutput('[{"path":"<stdin>","diagnostics":[]}]'), [
      { path: "<stdin>", diagnostics: [] },
    ]);
    assert.deepEqual(parseLintOutput("[]"), []);
  });

  it("preserves CJK and astral-plane UTF-16 positions", () => {
    const stdout = JSON.stringify([
      {
        path: "<stdin>",
        diagnostics: [
          {
            rule_id: "no-todo",
            severity: "warning",
            message: "あ x and 😀x",
            span: { start: 4, end: 5 },
            position: {
              start: { line: 1, column: 3, utf16Column: 3 },
              end: { line: 1, column: 4, utf16Column: 4 },
            },
            fixes: [
              {
                span: { start: 13, end: 14 },
                position: {
                  start: { line: 1, column: 10, utf16Column: 11 },
                  end: { line: 1, column: 11, utf16Column: 12 },
                },
                replacement: "y",
              },
            ],
          },
        ],
      },
    ]);

    const fix = parseLintOutput(stdout)[0]?.diagnostics[0]?.fixes[0];
    assert.deepEqual(fix?.position, {
      start: { line: 1, column: 10, utf16Column: 11 },
      end: { line: 1, column: 11, utf16Column: 12 },
    });
    assert.deepEqual(toZeroBasedRange(fix?.position ?? { start: { line: 1, column: 1, utf16Column: 1 }, end: { line: 1, column: 1, utf16Column: 1 } }), {
      start: { line: 0, character: 10 },
      end: { line: 0, character: 11 },
    });
  });

  it("tolerates additive unknown fields and normalizes severity case", () => {
    const stdout = JSON.stringify([
      {
        path: "<stdin>",
        future_field: true,
        diagnostics: [
          {
            ...makeDiagnostic(),
            severity: "ERROR",
            extra: { nested: true },
          },
        ],
      },
    ]);

    const reports = parseLintOutput(stdout);
    assert.equal(reports[0]?.diagnostics[0]?.severity, "error");
  });

  it("strips a UTF-8 BOM before parsing", () => {
    const reports = parseLintOutput('\uFEFF[{"path":"<stdin>","diagnostics":[]}]');
    assert.deepEqual(reports, [{ path: "<stdin>", diagnostics: [] }]);
  });

  it("throws a clear error on invalid JSON", () => {
    assert.throws(
      () => parseLintOutput("not json"),
      /Invalid tzlint JSON output/,
    );
    assert.throws(() => parseLintOutput(""), /Invalid tzlint JSON output/);
  });

  it("throws clear errors on invalid shapes", () => {
    assert.throws(
      () => parseLintOutput("{}"),
      /Invalid tzlint JSON output at root: expected an array/,
    );
    assert.throws(
      () => parseLintOutput('[{"path":"<stdin>"}]'),
      /diagnostics: expected an array/,
    );
    assert.throws(
      () =>
        parseLintOutput(
          JSON.stringify([{ path: "<stdin>", diagnostics: [makeDiagnostic({ severity: "fatal" as never })] }]),
        ),
      /severity: expected one of/,
    );
    assert.throws(
      () =>
        parseLintOutput(
          JSON.stringify([
            {
              path: "<stdin>",
              diagnostics: [
                makeDiagnostic({
                  span: { start: 5, end: 4 },
                }),
              ],
            },
          ]),
        ),
      /span end .* must be greater than or equal to start/,
    );
    assert.throws(
      () =>
        parseLintOutput(
          JSON.stringify([
            {
              path: "<stdin>",
              diagnostics: [
                makeDiagnostic({ fixes: [{ ...makeFix(0, 1, "x"), replacement: 1 as never }] }),
              ],
            },
          ]),
        ),
      /replacement: expected a string/,
    );
    assert.throws(
      () =>
        parseLintOutput(
          JSON.stringify([
            {
              path: "<stdin>",
              diagnostics: [
                makeDiagnostic({
                  position: {
                    start: { line: 0, column: 1, utf16Column: 1 },
                    end: { line: 1, column: 1, utf16Column: 1 },
                  },
                }),
              ],
            },
          ]),
        ),
      /line: expected a positive integer/,
    );
  });
});

describe("toZeroBasedRange", () => {
  it("converts 1-based lines and UTF-16 columns to 0-based positions", () => {
    assert.deepEqual(
      toZeroBasedRange({
        start: { line: 1, column: 3, utf16Column: 3 },
        end: { line: 1, column: 4, utf16Column: 4 },
      }),
      {
        start: { line: 0, character: 2 },
        end: { line: 0, character: 3 },
      },
    );
  });

  it("maps astral-plane UTF-16 columns straight through", () => {
    assert.deepEqual(
      toZeroBasedRange({
        start: { line: 2, column: 2, utf16Column: 3 },
        end: { line: 2, column: 3, utf16Column: 4 },
      }),
      {
        start: { line: 1, character: 2 },
        end: { line: 1, character: 3 },
      },
    );
  });

  it("clamps out-of-range values to zero", () => {
    assert.deepEqual(
      toZeroBasedRange({
        start: { line: 0, column: 0, utf16Column: 0 },
        end: { line: -1, column: 0, utf16Column: -5 },
      }),
      {
        start: { line: 0, character: 0 },
        end: { line: 0, character: 0 },
      },
    );
  });
});

describe("mapSeverity", () => {
  it("normalizes known severities case-insensitively", () => {
    assert.equal(mapSeverity("error"), "error");
    assert.equal(mapSeverity("WARNING"), "warning");
    assert.equal(mapSeverity(" Info "), "info");
    assert.equal(mapSeverity("information"), "info");
    assert.equal(mapSeverity("Hint"), "hint");
  });

  it("falls back to warning for unknown values", () => {
    assert.equal(mapSeverity("fatal"), "warning");
    assert.equal(mapSeverity(""), "warning");
  });
});

describe("buildCliArgs", () => {
  it("builds lint args with JSON format and stdin", () => {
    assert.deepEqual(buildCliArgs("lint"), ["lint", "-", "--format", "json"]);
  });

  it("appends -c for a non-empty config path", () => {
    assert.deepEqual(buildCliArgs("lint", "/tmp/tzlintrc.json"), [
      "lint",
      "-",
      "--format",
      "json",
      "-c",
      "/tmp/tzlintrc.json",
    ]);
    assert.deepEqual(buildCliArgs("lint", "  "), ["lint", "-", "--format", "json"]);
  });

  it("builds fix args with stdin and optional config", () => {
    assert.deepEqual(buildCliArgs("fix"), ["fix", "-"]);
    assert.deepEqual(buildCliArgs("fix", "config.json"), [
      "fix",
      "-",
      "-c",
      "config.json",
    ]);
  });
});

describe("selectNonOverlappingFixes", () => {
  it("sorts by span and keeps adjacent fixes while dropping overlaps", () => {
    const fixes = [
      makeFix(10, 15, "B"),
      makeFix(0, 5, "A"),
      makeFix(3, 8, "overlap-1"),
      makeFix(5, 10, "C"),
      makeFix(4, 12, "overlap-2"),
    ];

    assert.deepEqual(
      selectNonOverlappingFixes(fixes).map((fix) => fix.replacement),
      ["A", "C", "B"],
    );
    // Input is not mutated.
    assert.equal(fixes[0]?.replacement, "B");
  });

  it("drops duplicate spans and duplicate zero-width insertions deterministically", () => {
    const fixes = [
      makeFix(5, 5, "z-insert"),
      makeFix(0, 3, "B"),
      makeFix(0, 3, "A"),
      makeFix(5, 5, "a-insert"),
    ];

    const selected = selectNonOverlappingFixes(fixes);
    assert.deepEqual(
      selected.map((fix) => fix.replacement),
      ["A", "a-insert"],
    );
    // Independent of input order.
    assert.deepEqual(
      selectNonOverlappingFixes([...fixes].reverse()).map((fix) => fix.replacement),
      ["A", "a-insert"],
    );
  });

  it("handles an empty list", () => {
    assert.deepEqual(selectNonOverlappingFixes([]), []);
  });
});
