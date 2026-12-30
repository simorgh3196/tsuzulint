import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  DEFAULT_BINARY_PATH,
  buildDocumentSelector,
  buildLspArgs,
  isBinaryNotFoundError,
  isSupportedLanguage,
  missingBinaryMessage,
  normalizeBinaryPath,
} from "./lspConfig";

describe("buildLspArgs", () => {
  it("runs the lsp subcommand with no config path", () => {
    assert.deepEqual(buildLspArgs(), ["lsp"]);
    assert.deepEqual(buildLspArgs(""), ["lsp"]);
    assert.deepEqual(buildLspArgs("   "), ["lsp"]);
  });

  it("passes a trimmed config path as the global --config option", () => {
    assert.deepEqual(buildLspArgs("/tmp/tzlintrc.json"), [
      "--config",
      "/tmp/tzlintrc.json",
      "lsp",
    ]);
    assert.deepEqual(buildLspArgs("  configs/tzlint.json  "), [
      "--config",
      "configs/tzlint.json",
      "lsp",
    ]);
  });
});

describe("buildDocumentSelector", () => {
  it("selects Markdown, CSV, and TSV for file and untitled schemes with pattern fallback", () => {
    const selector = buildDocumentSelector();

    assert.deepEqual(selector, [
      { language: "markdown", scheme: "file" },
      { language: "markdown", scheme: "untitled" },
      { language: "csv", scheme: "file" },
      { language: "csv", scheme: "untitled" },
      { language: "tsv", scheme: "file" },
      { language: "tsv", scheme: "untitled" },
      { scheme: "file", pattern: "**/*.{csv,tsv}" },
      { scheme: "untitled", pattern: "**/*.{csv,tsv}" },
    ]);
  });
});

describe("normalizeBinaryPath", () => {
  it("trims configured values and falls back to tzlint", () => {
    assert.equal(normalizeBinaryPath(), "tzlint");
    assert.equal(normalizeBinaryPath(""), "tzlint");
    assert.equal(normalizeBinaryPath("   "), "tzlint");
    assert.equal(normalizeBinaryPath("  /usr/local/bin/tzlint  "), "/usr/local/bin/tzlint");
    assert.equal(normalizeBinaryPath(DEFAULT_BINARY_PATH), "tzlint");
  });
});

describe("isSupportedLanguage", () => {
  it("accepts markdown, csv, and tsv only", () => {
    assert.equal(isSupportedLanguage("markdown"), true);
    assert.equal(isSupportedLanguage("csv"), true);
    assert.equal(isSupportedLanguage("tsv"), true);
    assert.equal(isSupportedLanguage("plaintext"), false);
    assert.equal(isSupportedLanguage("typescript"), false);
    assert.equal(isSupportedLanguage(""), false);
  });
});

describe("missingBinaryMessage", () => {
  it("names the binary and the setting to fix", () => {
    const message = missingBinaryMessage("/opt/bin/tzlint");
    assert.match(message, /\/opt\/bin\/tzlint/);
    assert.match(message, /tzlint\.binaryPath/);
  });
});

describe("isBinaryNotFoundError", () => {
  it("detects ENOENT on Error objects and plain records", () => {
    const error = new Error("spawn tzlint ENOENT");
    assert.equal(isBinaryNotFoundError(error), true);

    const coded = Object.assign(new Error("not found"), { code: "ENOENT" });
    assert.equal(isBinaryNotFoundError(coded), true);

    assert.equal(isBinaryNotFoundError({ code: "ENOENT", message: "missing" }), true);
    assert.equal(isBinaryNotFoundError({ code: "EACCES", message: "permission denied" }), false);
  });

  it("detects ENOENT in languageclient's spawn rejection strings", () => {
    assert.equal(
      isBinaryNotFoundError(
        "Launching server using command tzlint failed. Error: spawn tzlint ENOENT",
      ),
      true,
    );
    assert.equal(isBinaryNotFoundError("Launching server failed"), false);
  });

  it("follows cause chains and aggregate errors", () => {
    const nested = new Error("wrapper", { cause: "spawn tzlint ENOENT" });
    assert.equal(isBinaryNotFoundError(nested), true);

    const aggregate = new Error("all failed");
    Object.defineProperty(aggregate, "errors", {
      value: [new Error("permission denied"), { code: "ENOENT" }],
    });
    assert.equal(isBinaryNotFoundError(aggregate), true);
  });

  it("ignores non-errors, unrelated errors, and cyclic chains", () => {
    assert.equal(isBinaryNotFoundError(undefined), false);
    assert.equal(isBinaryNotFoundError(null), false);
    assert.equal(isBinaryNotFoundError(42), false);
    assert.equal(isBinaryNotFoundError(new Error("connection closed")), false);

    const cyclic = new Error("loop");
    Object.defineProperty(cyclic, "cause", { value: cyclic });
    assert.equal(isBinaryNotFoundError(cyclic), false);
  });
});
