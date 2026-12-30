import * as path from "node:path";
import * as vscode from "vscode";

import {
  type Diagnostic as TzlintDiagnostic,
  type FileReport,
  type Fix as TzlintFix,
  type Severity,
  type ZeroBasedRange,
  mapSeverity,
  parseLintOutput,
  selectNonOverlappingFixes,
  toZeroBasedRange,
} from "./protocol";
import { BinaryNotFoundError, isAbortError, runTzlint } from "./runner";

const SOURCE_FIX_ALL = vscode.CodeActionKind.SourceFixAll.append("tzlint");

interface ExtensionSettings {
  binaryPath: string;
  configPath: string;
  runOnChange: boolean;
  runOnSave: boolean;
  debounceMs: number;
}

interface DocumentState {
  /** Document version the diagnostics (and their fixes) were computed for. */
  version: number;
  diagnostics: TzlintDiagnostic[];
}

function readSettings(scope?: vscode.ConfigurationScope): ExtensionSettings {
  const config = vscode.workspace.getConfiguration("tzlint", scope);
  const rawBinary = config.get<string>("binaryPath", "tzlint");
  const rawConfigPath = config.get<string>("configPath", "");
  const rawDebounce = config.get<number>("debounceMs", 500);
  const binaryPath = rawBinary.trim() || "tzlint";
  const configPath = rawConfigPath.trim();
  const debounceMs = Number.isFinite(rawDebounce) ? Math.max(0, rawDebounce) : 500;

  return {
    binaryPath,
    configPath,
    runOnChange: config.get<boolean>("runOnChange", true),
    runOnSave: config.get<boolean>("runOnSave", true),
    debounceMs,
  };
}

function workingDirectoryFor(document: vscode.TextDocument): string | undefined {
  if (document.uri.scheme === "file") {
    return path.dirname(document.uri.fsPath);
  }
  return vscode.workspace.getWorkspaceFolder(document.uri)?.uri.fsPath;
}

function toDiagnosticSeverity(severity: Severity): vscode.DiagnosticSeverity {
  switch (severity) {
    case "error":
      return vscode.DiagnosticSeverity.Error;
    case "warning":
      return vscode.DiagnosticSeverity.Warning;
    case "info":
      return vscode.DiagnosticSeverity.Information;
    case "hint":
      return vscode.DiagnosticSeverity.Hint;
  }
}

function toVscodeRange(range: ZeroBasedRange): vscode.Range {
  return new vscode.Range(
    range.start.line,
    range.start.character,
    range.end.line,
    range.end.character,
  );
}

function isVscodeUri(value: unknown): value is vscode.Uri {
  return (
    typeof value === "object" &&
    value !== null &&
    "scheme" in value &&
    typeof value.scheme === "string" &&
    "fsPath" in value &&
    typeof value.fsPath === "string"
  );
}

function diagnosticCodeToString(code: vscode.Diagnostic["code"]): string | undefined {
  if (typeof code === "string") {
    return code;
  }
  if (typeof code === "number") {
    return String(code);
  }
  if (code !== undefined && typeof code === "object" && "value" in code) {
    return String(code.value);
  }
  return undefined;
}

class TzlintController implements vscode.Disposable {
  private readonly diagnosticCollection: vscode.DiagnosticCollection;
  private readonly output: vscode.OutputChannel;
  private readonly states = new Map<string, DocumentState>();
  private readonly activeRuns = new Map<string, AbortController>();
  private readonly timers = new Map<string, NodeJS.Timeout>();
  private readonly diagnosticData = new WeakMap<vscode.Diagnostic, TzlintDiagnostic>();
  private readonly reportedProblems = new Set<string>();

  constructor(context: vscode.ExtensionContext) {
    this.diagnosticCollection = vscode.languages.createDiagnosticCollection("tzlint");
    this.output = vscode.window.createOutputChannel("TsuzuLint");

    context.subscriptions.push(
      this,
      vscode.commands.registerCommand("tzlint.lint", (uri?: unknown) =>
        this.commandLint(uri),
      ),
      vscode.commands.registerCommand("tzlint.fix", (uri?: unknown) =>
        this.commandFix(uri),
      ),
      vscode.commands.registerCommand("tzlint.fixAll", (uri?: unknown) =>
        this.commandFixAll(uri),
      ),
      vscode.languages.registerCodeActionsProvider(
        { language: "markdown" },
        {
          provideCodeActions: (document, range, actionContext, token) =>
            this.provideCodeActions(document, range, actionContext, token),
        },
        {
          providedCodeActionKinds: [vscode.CodeActionKind.QuickFix, SOURCE_FIX_ALL],
        },
      ),
      vscode.workspace.onDidOpenTextDocument((document) => this.handleOpen(document)),
      vscode.workspace.onDidSaveTextDocument((document) => this.handleSave(document)),
      vscode.workspace.onDidChangeTextDocument((event) => this.handleChange(event)),
      vscode.workspace.onDidCloseTextDocument((document) => this.handleClose(document)),
      vscode.workspace.onDidChangeConfiguration((event) =>
        this.handleConfigurationChange(event),
      ),
    );
  }

  dispose(): void {
    for (const timer of this.timers.values()) {
      clearTimeout(timer);
    }
    this.timers.clear();
    for (const controller of this.activeRuns.values()) {
      controller.abort();
    }
    this.activeRuns.clear();
    this.states.clear();
    this.diagnosticCollection.dispose();
    this.output.dispose();
  }

  private handleOpen(document: vscode.TextDocument): void {
    if (document.languageId !== "markdown") {
      return;
    }
    void this.lintDocument(document);
  }

  private handleSave(document: vscode.TextDocument): void {
    if (document.languageId !== "markdown") {
      return;
    }
    if (readSettings(document.uri).runOnSave) {
      void this.lintDocument(document);
    }
  }

  private handleChange(event: vscode.TextDocumentChangeEvent): void {
    const document = event.document;
    if (document.languageId !== "markdown") {
      return;
    }

    const key = document.uri.toString();
    this.cancelTimer(key);
    this.abortActive(key);

    const settings = readSettings(document.uri);
    if (!settings.runOnChange) {
      return;
    }

    const timer = setTimeout(() => {
      this.timers.delete(key);
      if (document.isClosed) {
        return;
      }
      void this.lintDocument(document);
    }, settings.debounceMs);
    this.timers.set(key, timer);
  }

  private handleClose(document: vscode.TextDocument): void {
    const key = document.uri.toString();
    this.cancelTimer(key);
    this.abortActive(key);
    this.states.delete(key);
    this.diagnosticCollection.delete(document.uri);
  }

  private handleConfigurationChange(event: vscode.ConfigurationChangeEvent): void {
    if (!event.affectsConfiguration("tzlint")) {
      return;
    }

    this.reportedProblems.clear();
    this.cancelAllTimers();
    this.abortAllActive();

    for (const document of vscode.workspace.textDocuments) {
      if (document.languageId === "markdown") {
        void this.lintDocument(document);
      }
    }
  }

  private cancelTimer(key: string): void {
    const timer = this.timers.get(key);
    if (timer !== undefined) {
      clearTimeout(timer);
      this.timers.delete(key);
    }
  }

  private cancelAllTimers(): void {
    for (const timer of this.timers.values()) {
      clearTimeout(timer);
    }
    this.timers.clear();
  }

  private abortActive(key: string): void {
    const controller = this.activeRuns.get(key);
    if (controller !== undefined) {
      controller.abort();
    }
  }

  private abortAllActive(): void {
    for (const controller of this.activeRuns.values()) {
      controller.abort();
    }
  }

  private missingBinaryKey(binaryPath: string): string {
    return `missing-binary:${binaryPath}`;
  }

  private clearReportedProblems(binaryPath: string): void {
    const missingKey = this.missingBinaryKey(binaryPath);
    for (const reported of [...this.reportedProblems]) {
      if (reported === missingKey || reported.startsWith("run:")) {
        this.reportedProblems.delete(reported);
      }
    }
  }

  private reportProblem(document: vscode.TextDocument, binaryPath: string, error: unknown): void {
    const key = document.uri.toString();
    this.diagnosticCollection.delete(document.uri);
    this.states.delete(key);

    const message = error instanceof Error ? error.message : String(error);
    if (error instanceof BinaryNotFoundError) {
      const reportKey = this.missingBinaryKey(binaryPath);
      if (this.reportedProblems.has(reportKey)) {
        return;
      }
      this.reportedProblems.add(reportKey);
      this.output.appendLine(`[error] ${message}`);
      void vscode.window
        .showWarningMessage(
          `TsuzuLint: ${message}`,
          "Open Settings",
          "Show Log",
        )
        .then((choice) => {
          if (choice === "Open Settings") {
            void vscode.commands.executeCommand(
              "workbench.action.openSettings",
              "tzlint.binaryPath",
            );
          } else if (choice === "Show Log") {
            this.output.show(true);
          }
        });
      return;
    }

    const reportKey = `run:${message}`;
    if (this.reportedProblems.has(reportKey)) {
      return;
    }
    this.reportedProblems.add(reportKey);
    this.output.appendLine(`[error] ${message}`);
    void vscode.window.showWarningMessage(`TsuzuLint: ${message}`);
  }

  private async resolveDocument(uri?: unknown): Promise<vscode.TextDocument | undefined> {
    if (isVscodeUri(uri)) {
      const key = uri.toString();
      const open = vscode.workspace.textDocuments.find(
        (candidate) => candidate.uri.toString() === key,
      );
      if (open !== undefined) {
        return open;
      }
      try {
        return await vscode.workspace.openTextDocument(uri);
      } catch {
        return undefined;
      }
    }
    return vscode.window.activeTextEditor?.document;
  }

  private async requireMarkdownDocument(
    uri?: unknown,
  ): Promise<vscode.TextDocument | undefined> {
    const document = await this.resolveDocument(uri);
    if (document === undefined) {
      void vscode.window.showInformationMessage(
        "TsuzuLint: open a Markdown document to run this command.",
      );
      return undefined;
    }
    if (document.languageId !== "markdown") {
      void vscode.window.showInformationMessage(
        "TsuzuLint: the active document is not a Markdown document.",
      );
      return undefined;
    }
    return document;
  }

  async commandLint(uri?: unknown): Promise<boolean> {
    const document = await this.requireMarkdownDocument(uri);
    if (document === undefined) {
      return false;
    }
    return this.lintDocument(document);
  }

  async commandFix(uri?: unknown): Promise<boolean> {
    const document = await this.requireMarkdownDocument(uri);
    if (document === undefined) {
      return false;
    }
    const succeeded = await this.fixDocument(document);
    if (succeeded) {
      await this.lintDocument(document);
    }
    return succeeded;
  }

  async commandFixAll(uri?: unknown): Promise<boolean> {
    const document = await this.requireMarkdownDocument(uri);
    if (document === undefined) {
      return false;
    }
    return this.fixAllDocument(document);
  }

  async lintDocument(document: vscode.TextDocument): Promise<boolean> {
    if (document.languageId !== "markdown") {
      return false;
    }

    const key = document.uri.toString();
    this.cancelTimer(key);
    this.abortActive(key);

    const controller = new AbortController();
    this.activeRuns.set(key, controller);

    const version = document.version;
    const settings = readSettings(document.uri);
    const cwd = workingDirectoryFor(document);
    const input = document.getText();

    try {
      const result = await runTzlint("lint", input, {
        binaryPath: settings.binaryPath,
        configPath: settings.configPath || undefined,
        cwd,
        signal: controller.signal,
      });

      if (controller.signal.aborted || this.activeRuns.get(key) !== controller) {
        return false;
      }
      if (document.isClosed || document.version !== version) {
        return false;
      }

      const reports = parseLintOutput(result.stdout);
      const report: FileReport | undefined =
        reports.find((candidate) => candidate.path === "<stdin>") ?? reports[0];
      const diagnostics = report?.diagnostics ?? [];

      this.applyDiagnostics(document, version, diagnostics);
      this.clearReportedProblems(settings.binaryPath);
      return true;
    } catch (error) {
      if (isAbortError(error) || controller.signal.aborted) {
        return false;
      }
      if (this.activeRuns.get(key) !== controller) {
        return false;
      }
      if (document.isClosed || document.version !== version) {
        return false;
      }
      this.reportProblem(document, settings.binaryPath, error);
      return false;
    } finally {
      if (this.activeRuns.get(key) === controller) {
        this.activeRuns.delete(key);
      }
    }
  }

  private applyDiagnostics(
    document: vscode.TextDocument,
    version: number,
    diagnostics: TzlintDiagnostic[],
  ): void {
    const key = document.uri.toString();
    const vsDiagnostics = diagnostics.map((diagnostic) => {
      const range = toVscodeRange(toZeroBasedRange(diagnostic.position));
      const severity = mapSeverity(diagnostic.severity);
      const vsDiagnostic = new vscode.Diagnostic(
        range,
        diagnostic.message,
        toDiagnosticSeverity(severity),
      );
      vsDiagnostic.source = "tzlint";
      vsDiagnostic.code = diagnostic.rule_id;
      this.diagnosticData.set(vsDiagnostic, diagnostic);
      return vsDiagnostic;
    });

    this.states.set(key, { version, diagnostics });
    this.diagnosticCollection.set(document.uri, vsDiagnostics);
  }

  async fixDocument(document: vscode.TextDocument): Promise<boolean> {
    if (document.languageId !== "markdown") {
      return false;
    }

    const key = document.uri.toString();
    this.cancelTimer(key);
    this.abortActive(key);

    const controller = new AbortController();
    this.activeRuns.set(key, controller);

    const version = document.version;
    const original = document.getText();
    const settings = readSettings(document.uri);
    const cwd = workingDirectoryFor(document);

    try {
      const result = await runTzlint("fix", original, {
        binaryPath: settings.binaryPath,
        configPath: settings.configPath || undefined,
        cwd,
        signal: controller.signal,
      });

      if (controller.signal.aborted || this.activeRuns.get(key) !== controller) {
        return false;
      }
      if (document.isClosed || document.version !== version) {
        return false;
      }

      this.clearReportedProblems(settings.binaryPath);
      if (result.stdout === original) {
        return true;
      }

      const fullRange = new vscode.Range(
        document.positionAt(0),
        document.positionAt(original.length),
      );
      const edit = new vscode.WorkspaceEdit();
      edit.replace(document.uri, fullRange, result.stdout);
      return await vscode.workspace.applyEdit(edit);
    } catch (error) {
      if (isAbortError(error) || controller.signal.aborted) {
        return false;
      }
      if (this.activeRuns.get(key) !== controller) {
        return false;
      }
      if (document.isClosed || document.version !== version) {
        return false;
      }
      this.reportProblem(document, settings.binaryPath, error);
      return false;
    } finally {
      if (this.activeRuns.get(key) === controller) {
        this.activeRuns.delete(key);
      }
    }
  }

  async fixAllDocument(document: vscode.TextDocument): Promise<boolean> {
    if (document.languageId !== "markdown") {
      return false;
    }

    const key = document.uri.toString();
    let state = this.states.get(key);
    if (state === undefined || state.version !== document.version) {
      const linted = await this.lintDocument(document);
      if (!linted) {
        return false;
      }
      state = this.states.get(key);
      if (state === undefined || state.version !== document.version) {
        return false;
      }
    }

    const fixes = selectNonOverlappingFixes(
      state.diagnostics.flatMap((diagnostic) => diagnostic.fixes),
    );
    if (fixes.length === 0) {
      void vscode.window.showInformationMessage(
        "TsuzuLint: no fixes available for this document.",
      );
      return false;
    }

    const edit = this.buildEdit(document, fixes);
    const applied = await vscode.workspace.applyEdit(edit);
    if (!applied) {
      void vscode.window.showWarningMessage("TsuzuLint: could not apply fixes.");
      return false;
    }

    await this.lintDocument(document);
    return true;
  }

  private buildEdit(document: vscode.TextDocument, fixes: readonly TzlintFix[]): vscode.WorkspaceEdit {
    const edit = new vscode.WorkspaceEdit();
    for (const fix of fixes) {
      edit.replace(
        document.uri,
        toVscodeRange(toZeroBasedRange(fix.position)),
        fix.replacement,
      );
    }
    return edit;
  }

  private hasFreshState(document: vscode.TextDocument): boolean {
    const state = this.states.get(document.uri.toString());
    return state !== undefined && state.version === document.version;
  }

  private resolveDiagnostic(
    document: vscode.TextDocument,
    vsDiagnostic: vscode.Diagnostic,
  ): TzlintDiagnostic | undefined {
    const direct = this.diagnosticData.get(vsDiagnostic);
    if (direct !== undefined) {
      return direct;
    }

    const state = this.states.get(document.uri.toString());
    if (state === undefined || state.version !== document.version) {
      return undefined;
    }
    const code = diagnosticCodeToString(vsDiagnostic.code);
    return state.diagnostics.find((candidate) => {
      if (candidate.message !== vsDiagnostic.message || candidate.rule_id !== code) {
        return false;
      }
      const range = toZeroBasedRange(candidate.position);
      return (
        vsDiagnostic.range.start.line === range.start.line &&
        vsDiagnostic.range.start.character === range.start.character &&
        vsDiagnostic.range.end.line === range.end.line &&
        vsDiagnostic.range.end.character === range.end.character
      );
    });
  }

  provideCodeActions(
    document: vscode.TextDocument,
    _range: vscode.Range | vscode.Selection,
    context: vscode.CodeActionContext,
    token: vscode.CancellationToken,
  ): vscode.CodeAction[] {
    if (document.languageId !== "markdown" || token.isCancellationRequested) {
      return [];
    }
    if (!this.hasFreshState(document)) {
      return [];
    }

    const actions: vscode.CodeAction[] = [];

    for (const vsDiagnostic of context.diagnostics) {
      const protocolDiagnostic = this.resolveDiagnostic(document, vsDiagnostic);
      if (protocolDiagnostic === undefined || protocolDiagnostic.fixes.length === 0) {
        continue;
      }
      const fixes = selectNonOverlappingFixes(protocolDiagnostic.fixes);
      if (fixes.length === 0) {
        continue;
      }
      const action = new vscode.CodeAction(
        `Fix: ${protocolDiagnostic.message}`,
        vscode.CodeActionKind.QuickFix,
      );
      action.diagnostics = [vsDiagnostic];
      action.isPreferred = true;
      action.edit = this.buildEdit(document, fixes);
      action.command = {
        command: "tzlint.lint",
        title: "Re-lint with TsuzuLint",
        arguments: [document.uri],
      };
      actions.push(action);
    }

    const state = this.states.get(document.uri.toString());
    if (state !== undefined) {
      const fixAllFixes = selectNonOverlappingFixes(
        state.diagnostics.flatMap((diagnostic) => diagnostic.fixes),
      );
      if (fixAllFixes.length > 0) {
        const fixAll = new vscode.CodeAction(
          "Fix all TsuzuLint issues",
          SOURCE_FIX_ALL,
        );
        fixAll.edit = this.buildEdit(document, fixAllFixes);
        fixAll.command = {
          command: "tzlint.lint",
          title: "Re-lint with TsuzuLint",
          arguments: [document.uri],
        };
        actions.push(fixAll);
      }
    }

    return actions;
  }
}

export function activate(context: vscode.ExtensionContext): void {
  context.subscriptions.push(new TzlintController(context));
}

export function deactivate(): void {
  // Subscriptions (including the controller) are disposed by VSCode.
}
