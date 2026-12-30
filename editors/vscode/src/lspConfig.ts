/**
 * Pure configuration helpers for the TsuzuLint LSP client.
 *
 * This module intentionally does not import `vscode`, so it can be exercised directly in Node.
 */

export const DEFAULT_BINARY_PATH = "tzlint";

export const SUPPORTED_LANGUAGE_IDS = ["markdown", "csv", "tsv"] as const;

export type TzlintLanguageId = (typeof SUPPORTED_LANGUAGE_IDS)[number];

/**
 * Structural equivalent of LSP's `TextDocumentFilter` (kept local so this module stays
 * VSCode-free): at least one of `language`, `scheme`, or `pattern` must be present.
 */
export type TzlintDocumentFilter =
  | { language: string; scheme?: string; pattern?: string }
  | { language?: string; scheme: string; pattern?: string }
  | { language?: string; scheme?: string; pattern: string };

const ENOENT_PATTERN = /\bENOENT\b/;
const MAX_ERROR_DEPTH = 5;

/**
 * Build the arguments passed to the `tzlint` binary for LSP mode.
 *
 * `--config` is a clap global option, so `tzlint --config <PATH> lsp` matches the CLI's
 * documented configuration surface.
 */
export function buildLspArgs(configPath?: string): string[] {
  const trimmed = configPath?.trim();
  if (trimmed) {
    return ["--config", trimmed, "lsp"];
  }
  return ["lsp"];
}

/**
 * Document selector for `LanguageClient`. Markdown is matched by language id, while CSV/TSV
 * also get a file-pattern fallback so plain-text `.csv`/`.tsv` documents still reach the server
 * (which selects its format processor from the URI extension or the document's language id).
 */
export function buildDocumentSelector(): TzlintDocumentFilter[] {
  return [
    { language: "markdown", scheme: "file" },
    { language: "markdown", scheme: "untitled" },
    { language: "csv", scheme: "file" },
    { language: "csv", scheme: "untitled" },
    { language: "tsv", scheme: "file" },
    { language: "tsv", scheme: "untitled" },
    { scheme: "file", pattern: "**/*.{csv,tsv}" },
    { scheme: "untitled", pattern: "**/*.{csv,tsv}" },
  ];
}

/** Trim a configured binary path, falling back to `tzlint` when empty. */
export function normalizeBinaryPath(raw?: string): string {
  const trimmed = raw?.trim();
  return trimmed ? trimmed : DEFAULT_BINARY_PATH;
}

/** Whether `languageId` is a document language handled by the TsuzuLint server. */
export function isSupportedLanguage(languageId: string): languageId is TzlintLanguageId {
  return SUPPORTED_LANGUAGE_IDS.some((supported) => supported === languageId);
}

/** Structural subset of `vscode.TextDocument` needed to mirror `buildDocumentSelector()`. */
export interface DocumentLike {
  languageId: string;
  uri: { scheme: string; path: string };
}

/** Whether `path` ends with a supported `.csv`/`.tsv` extension (ASCII case-insensitive). */
export function hasSupportedExtension(path: string): boolean {
  return /\.(csv|tsv)$/i.test(path);
}

/**
 * Whether `document` matches the client's document selector, so commands accept exactly the
 * documents that can receive server diagnostics (including plain-text `.csv`/`.tsv` files and
 * untitled documents whose language id is csv/tsv).
 */
export function isSupportedDocument(document: DocumentLike): boolean {
  if (document.uri.scheme !== "file" && document.uri.scheme !== "untitled") {
    return false;
  }
  return isSupportedLanguage(document.languageId) || hasSupportedExtension(document.uri.path);
}

/** Human-readable message shown when the configured binary cannot be spawned. */
export function missingBinaryMessage(binaryPath: string): string {
  return `Could not find the tzlint binary "${binaryPath}". Install tzlint or set "tzlint.binaryPath".`;
}

/**
 * Detect a missing-executable (`ENOENT`) failure across Error objects, plain rejection records,
 * string errors (as produced by `vscode-languageclient` spawn wrappers), and cause chains.
 */
export function isBinaryNotFoundError(error: unknown): boolean {
  return detectsEnoent(error, new Set<unknown>(), 0);
}

function detectsEnoent(error: unknown, seen: Set<unknown>, depth: number): boolean {
  if (depth > MAX_ERROR_DEPTH) {
    return false;
  }
  if (typeof error === "string") {
    return ENOENT_PATTERN.test(error);
  }
  if (typeof error !== "object" || error === null) {
    return false;
  }
  if (seen.has(error)) {
    return false;
  }
  seen.add(error);

  if ("code" in error && error.code === "ENOENT") {
    return true;
  }
  if ("message" in error && typeof error.message === "string" && ENOENT_PATTERN.test(error.message)) {
    return true;
  }
  if ("errors" in error && Array.isArray(error.errors)) {
    for (const nested of error.errors) {
      if (detectsEnoent(nested, seen, depth + 1)) {
        return true;
      }
    }
  }
  if ("cause" in error && error.cause !== undefined) {
    return detectsEnoent(error.cause, seen, depth + 1);
  }
  return false;
}
