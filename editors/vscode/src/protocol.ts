/**
 * Pure protocol helpers for the TsuzuLint JSON contract (see `docs/json-output.md`).
 *
 * This module intentionally does not import `vscode`, so it can be exercised directly in Node.
 */

export type Severity = "error" | "warning" | "info" | "hint";

export interface Span {
  start: number;
  end: number;
}

export interface PositionPoint {
  /** 1-based line. */
  line: number;
  /** 1-based column counted in Unicode scalar values. */
  column: number;
  /** 1-based column counted in UTF-16 code units. */
  utf16Column: number;
}

export interface PositionRange {
  start: PositionPoint;
  end: PositionPoint;
}

export interface Fix {
  span: Span;
  position: PositionRange;
  replacement: string;
}

export interface Diagnostic {
  rule_id: string;
  severity: Severity;
  message: string;
  span: Span;
  position: PositionRange;
  fixes: Fix[];
}

export interface FileReport {
  path: string;
  diagnostics: Diagnostic[];
}

export interface ZeroBasedPosition {
  line: number;
  character: number;
}

export interface ZeroBasedRange {
  start: ZeroBasedPosition;
  end: ZeroBasedPosition;
}

function fail(path: string, message: string): never {
  throw new Error(`Invalid tzlint JSON output at ${path}: ${message}`);
}

function asObject(value: unknown, path: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    fail(path, "expected an object");
  }
  return value as Record<string, unknown>;
}

function asArray(value: unknown, path: string): unknown[] {
  if (!Array.isArray(value)) {
    fail(path, "expected an array");
  }
  return value;
}

function asString(value: unknown, path: string): string {
  if (typeof value !== "string") {
    fail(path, "expected a string");
  }
  return value;
}

function asFiniteNumber(value: unknown, path: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    fail(path, "expected a finite number");
  }
  return value;
}

function asNonNegativeInteger(value: unknown, path: string): number {
  const number = asFiniteNumber(value, path);
  if (!Number.isInteger(number) || number < 0) {
    fail(path, "expected a non-negative integer");
  }
  return number;
}

function asPositiveInteger(value: unknown, path: string): number {
  const number = asFiniteNumber(value, path);
  if (!Number.isInteger(number) || number < 1) {
    fail(path, "expected a positive integer");
  }
  return number;
}

function parseSpan(value: unknown, path: string): Span {
  const object = asObject(value, path);
  const start = asNonNegativeInteger(object["start"], `${path}.start`);
  const end = asNonNegativeInteger(object["end"], `${path}.end`);
  if (end < start) {
    fail(path, `span end (${end}) must be greater than or equal to start (${start})`);
  }
  return { start, end };
}

function parsePositionPoint(value: unknown, path: string): PositionPoint {
  const object = asObject(value, path);
  return {
    line: asPositiveInteger(object["line"], `${path}.line`),
    column: asPositiveInteger(object["column"], `${path}.column`),
    utf16Column: asPositiveInteger(object["utf16Column"], `${path}.utf16Column`),
  };
}

function parsePositionRange(value: unknown, path: string): PositionRange {
  const object = asObject(value, path);
  return {
    start: parsePositionPoint(object["start"], `${path}.start`),
    end: parsePositionPoint(object["end"], `${path}.end`),
  };
}

function parseSeverity(value: unknown, path: string): Severity {
  const raw = asString(value, path).trim().toLowerCase();
  if (raw === "error" || raw === "warning" || raw === "info" || raw === "hint") {
    return raw;
  }
  fail(path, `expected one of "error", "warning", "info", "hint" (got ${JSON.stringify(value)})`);
}

function parseFix(value: unknown, path: string): Fix {
  const object = asObject(value, path);
  return {
    span: parseSpan(object["span"], `${path}.span`),
    position: parsePositionRange(object["position"], `${path}.position`),
    replacement: asString(object["replacement"], `${path}.replacement`),
  };
}

function parseDiagnostic(value: unknown, path: string): Diagnostic {
  const object = asObject(value, path);
  const fixes = asArray(object["fixes"], `${path}.fixes`).map((fix, index) =>
    parseFix(fix, `${path}.fixes[${index}]`),
  );
  return {
    rule_id: asString(object["rule_id"], `${path}.rule_id`),
    severity: parseSeverity(object["severity"], `${path}.severity`),
    message: asString(object["message"], `${path}.message`),
    span: parseSpan(object["span"], `${path}.span`),
    position: parsePositionRange(object["position"], `${path}.position`),
    fixes,
  };
}

function parseFileReport(value: unknown, path: string): FileReport {
  const object = asObject(value, path);
  const diagnostics = asArray(object["diagnostics"], `${path}.diagnostics`).map((diagnostic, index) =>
    parseDiagnostic(diagnostic, `${path}.diagnostics[${index}]`),
  );
  return {
    path: asString(object["path"], `${path}.path`),
    diagnostics,
  };
}

/**
 * Parse and validate `tzlint lint --format json` stdout.
 *
 * Unknown extra keys are tolerated (the JSON contract evolves additively), while every
 * documented field is type- and range-checked so a malformed payload fails loudly.
 */
export function parseLintOutput(stdout: string): FileReport[] {
  const text = stdout.charCodeAt(0) === 0xfeff ? stdout.slice(1) : stdout;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(`Invalid tzlint JSON output: ${detail}`);
  }
  return asArray(parsed, "root").map((report, index) =>
    parseFileReport(report, `[${index}]`),
  );
}

/** Convert a 1-based protocol point to a 0-based VSCode-style position. */
function toZeroBasedPosition(point: PositionPoint): ZeroBasedPosition {
  return {
    line: Math.max(0, point.line - 1),
    character: Math.max(0, point.utf16Column - 1),
  };
}

/**
 * Convert a 1-based JSON position (UTF-16 columns) to a 0-based range whose `character`
 * fields are UTF-16 code unit offsets, as VSCode expects.
 */
export function toZeroBasedRange(position: PositionRange): ZeroBasedRange {
  return {
    start: toZeroBasedPosition(position.start),
    end: toZeroBasedPosition(position.end),
  };
}

/**
 * Normalize a severity string to the JSON contract's lowercase union.
 *
 * Accepts the VSCode-style `"information"` alias and falls back to `"warning"` for
 * unrecognized values so externally supplied severities never become undefined.
 */
export function mapSeverity(severity: string): Severity {
  switch (severity.trim().toLowerCase()) {
    case "error":
      return "error";
    case "warning":
      return "warning";
    case "info":
    case "information":
      return "info";
    case "hint":
      return "hint";
    default:
      return "warning";
  }
}

/**
 * Build the exact CLI arguments for linting or fixing a document passed on stdin.
 *
 * `lint` requests JSON output; `fix` writes the fixed document to stdout.
 */
export function buildCliArgs(mode: "lint" | "fix", configPath?: string): string[] {
  const args = mode === "lint" ? ["lint", "-", "--format", "json"] : ["fix", "-"];
  const config = configPath?.trim();
  if (config) {
    args.push("-c", config);
  }
  return args;
}

function compareFixes(a: Fix, b: Fix): number {
  if (a.span.start !== b.span.start) {
    return a.span.start - b.span.start;
  }
  if (a.span.end !== b.span.end) {
    return a.span.end - b.span.end;
  }
  if (a.replacement === b.replacement) {
    return 0;
  }
  return a.replacement < b.replacement ? -1 : 1;
}

/**
 * Sort fixes by span and keep a non-overlapping subset suitable for one `WorkspaceEdit`.
 *
 * Spans are half-open byte ranges (`[start, end)`), matching `docs/json-output.md`; adjacent
 * spans are kept, while overlaps and duplicate zero-width insertions are dropped. Ties are
 * broken by span then replacement text so the result does not depend on input order.
 */
export function selectNonOverlappingFixes(fixes: readonly Fix[]): Fix[] {
  const sorted = [...fixes].sort(compareFixes);
  const selected: Fix[] = [];
  let lastAccepted: Fix | undefined;

  for (const fix of sorted) {
    if (lastAccepted === undefined) {
      selected.push(fix);
      lastAccepted = fix;
      continue;
    }

    const overlapsLast = fix.span.start < lastAccepted.span.end;
    const duplicateSpan =
      fix.span.start === lastAccepted.span.start && fix.span.end === lastAccepted.span.end;
    const sameZeroWidthPoint =
      fix.span.start === fix.span.end &&
      lastAccepted.span.start === lastAccepted.span.end &&
      lastAccepted.span.end === fix.span.start;

    if (overlapsLast || duplicateSpan || sameZeroWidthPoint) {
      continue;
    }

    selected.push(fix);
    lastAccepted = fix;
  }

  return selected;
}
