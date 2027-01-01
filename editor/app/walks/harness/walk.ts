// `walk(name, options, body)`: one test that opens the built editor in its own browser, over its own
// copy of a fixture project and the stand-in host. What fails one is listed in `README.md`.

import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Command, ResponseBody } from '@ludion/protocol';
import { chromium, type Browser, type Locator, type Page } from 'playwright-core';
import { inject, test } from 'vitest';
import { ProtocolClient } from '../../src/protocol/client';
import { createHost, type Host } from '../host.ts';
import type { DialogAnswer } from '../host/dialog.ts';
import { findBrowser } from './browser.mjs';
import { BRIDGE, INVOKE, PROBLEM } from './bridge.ts';
import { serve, type Engine } from './engine.ts';
import { LIMIT_MS, STEP_MS } from './limits.ts';
import { withoutPicture } from './nopicture.ts';
import { FIXTURES, OUT, REPO_ROOT } from './paths.ts';

export interface WalkOptions {
  /** A folder under `walks/fixtures/`, copied before the walk. */
  readonly project: string;
  /** The scene the project opens on, when not the fixture's `default_scene`. */
  readonly scene?: string;
  /** Skipped where the engine draws nothing (no GPU, or `LUDION_FORBID_GPU=1`). */
  readonly needsPicture?: boolean;
}

/** A button's name or a text on screen, or a Playwright locator. */
export type Target = string | Locator;

const sleep = (ms: number): Promise<void> => new Promise((done) => setTimeout(done, ms));
const escaped = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

export class Walk {
  readonly #name: string;
  readonly #engines: Engine[] = [];
  readonly #problems: string[] = [];
  readonly #expected: { pattern: RegExp | string; seen: boolean }[] = [];
  readonly #host: Host;
  #browser: Browser | null = null;
  #page: Page | null = null;
  #client: { url: string; client: ProtocolClient } | null = null;
  #connected: string | null = null;
  #broken: () => void = () => {};
  /** Rejects when something fails the walk. */
  readonly failed: Promise<never>;

  readonly projectDir: string;
  readonly hasPicture: boolean = inject('hasPicture');

  constructor(name: string, options: WalkOptions) {
    this.#name = name;
    mkdirSync(OUT, { recursive: true });
    this.projectDir = join(mkdtempSync(join(OUT, `${name}-`)), 'project');
    cpSync(join(FIXTURES, options.project), this.projectDir, { recursive: true });
    if (options.scene !== undefined) {
      const manifest = join(this.projectDir, 'ludion.toml');
      const text = readFileSync(manifest, 'utf8');
      writeFileSync(manifest, text.replace(/^default_scene\s*=.*$/m, `default_scene = "${options.scene}"`));
    }
    this.failed = new Promise<never>((_, reject) => {
      this.#broken = () => reject(new Error(this.#problems.join('\n')));
    });
    this.failed.catch(() => {});
    this.#host = createHost({
      projectDir: this.projectDir,
      repoRoot: REPO_ROOT,
      emit: async (event, payload) => {
        await this.#page?.evaluate(([e, p]) => (window as unknown as { __walkEmit(e: unknown, p: unknown): void }).__walkEmit(e, p), [event, payload] as const).catch(() => {});
      },
      engine: (engine) => {
        this.#engines.push(engine);
        return engine;
      },
      fail: (message) => this.#problem(message),
    });
  }

  get page(): Page {
    if (this.#page === null) throw new Error('no page yet: begin with `w.openProject()` or `w.connect()`');
    return this.#page;
  }

  #problem(text: string): void {
    this.#problems.push(text);
    this.#broken();
  }

  /** What the page said went wrong, unless the walk expected it. */
  #reported(kind: string, text: string): void {
    // Where there is no picture, the engine's own words for that are no failure.
    if (!this.hasPicture && /L2003|no compatible GPU adapter/.test(text)) return;
    const expected = this.#expected.find(({ pattern }) => (typeof pattern === 'string' ? text.includes(pattern) : pattern.test(text)));
    if (expected !== undefined) {
      expected.seen = true;
      return;
    }
    this.#problem(`${kind}: ${text}`);
  }

  /** Expects a refusal the walk provokes: a banner or console error that matches is no failure, and
   *  none at all is one. */
  expectRefusal(pattern: RegExp | string): void {
    this.#expected.push({ pattern, seen: false });
  }

  async start(): Promise<void> {
    const executablePath = findBrowser();
    if (executablePath === null) throw new Error('no Chrome or Edge found; name one with LUDION_BROWSER');
    this.#browser = await chromium.launch({ executablePath, headless: true });
    const page = await this.#browser.newPage({ viewport: { width: 1440, height: 900 } });
    page.setDefaultTimeout(STEP_MS);
    if (!this.hasPicture) await withoutPicture(page);
    page.on('pageerror', (error) => this.#reported('page error', error.stack ?? error.message));
    page.on('console', (message) => {
      if (message.type() === 'error') this.#reported('console.error', message.text());
    });
    await page.exposeBinding(INVOKE, async (_source, command: string, args: Record<string, unknown>) => {
      try {
        return { ok: await this.#host.invoke(command, args) };
      } catch (error) {
        return { error: error instanceof Error ? error.message : String(error) };
      }
    });
    await page.exposeBinding(PROBLEM, (_source, kind: string, text: string) => this.#reported(kind, text));
    await page.addInitScript(BRIDGE);
    this.#page = page;
  }

  /** Opens the editor on the walk's project, and waits until it is attached to the started game. */
  async openProject(): Promise<void> {
    await this.page.goto(inject('baseUrl'));
    await this.page.locator('.conn-chip').waitFor();
  }

  /** Attaches the open editor to a second engine on the same scene, through the connect form. */
  async connect(url?: string): Promise<void> {
    if (url === undefined) {
      const manifest = readFileSync(join(this.projectDir, 'ludion.toml'), 'utf8');
      const scene = /^default_scene\s*=\s*"([^"]+)"/m.exec(manifest)![1]!;
      const engine = serve(join(this.projectDir, scene), { cwd: this.projectDir });
      this.#engines.push(engine);
      url = await engine.listening;
    }
    if (this.page.url() === 'about:blank') await this.openProject();
    const chip = this.page.locator('.conn-chip');
    if (await chip.isVisible()) await chip.click();
    await this.type(this.page.getByLabel('Server URL'), url, { enter: false });
    await this.click('Connect');
    await chip.waitFor();
    this.#connected = url;
  }

  /** Waits until the viewport on screen shows frames; does nothing where the engine draws none. */
  async picture(): Promise<void> {
    if (!this.hasPicture) return;
    await this.page.locator('.vp-tr.ok').filter({ visible: true }).first().waitFor();
    await this.page.locator('.viewport-waiting').filter({ visible: true }).first().waitFor({ state: 'detached' });
  }

  /** The middle of the picture on screen, clear of its overlays, once two looks at it agree; `null`
   *  where the engine draws none. To see that an action changed the picture, take one before it. */
  async look(): Promise<Buffer | null> {
    if (!this.hasPicture) return null;
    await this.picture();
    let last: Buffer | null = null;
    return this.until('the picture to stand still', async () => {
      const box = await this.page.locator('.viewport-canvas').filter({ visible: true }).first().boundingBox();
      if (box === null) return null;
      const clip = { x: box.x + box.width * 0.2, y: box.y + box.height * 0.25, width: box.width * 0.6, height: box.height * 0.65 };
      // Further apart than two frames of the stream, and no screenshot on the heels of another.
      await sleep(300);
      const now = await this.page.screenshot({ clip });
      const still = last?.equals(now) === true;
      last = now;
      return still ? now : null;
    });
  }

  #locate(target: Target): Locator {
    if (typeof target !== 'string') return target;
    const page = this.page;
    // A button's accessible name may end in its shortcut; its `.label` is the name alone.
    return page
      .getByRole('button', { name: new RegExp(`^${escaped(target)}$`) })
      .or(page.getByRole('tab', { name: new RegExp(`^${escaped(target)}( ?\\d)?$`) }))
      .or(page.locator('button', { has: page.locator('.label', { hasText: new RegExp(`^${escaped(target)}$`) }) }))
      .or(page.getByText(target, { exact: true }))
      .filter({ visible: true })
      .first();
  }

  async click(target: Target): Promise<void> {
    await this.#locate(target).click();
  }

  /** Replaces the text of a field, and presses Enter unless told not to. */
  async type(target: Locator, text: string, { enter = true }: { enter?: boolean } = {}): Promise<void> {
    await target.fill(text);
    if (enter) await target.press('Enter');
  }

  async drag(from: Target, to: Target | { dx: number; dy: number }): Promise<void> {
    const centre = async (target: Target) => {
      const box = await this.#locate(target).boundingBox();
      if (box === null) throw new Error(`nothing on screen to drag: ${String(target)}`);
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    };
    const start = await centre(from);
    const end = typeof to === 'object' && 'dx' in to ? { x: start.x + to.dx, y: start.y + to.dy } : await centre(to);
    await this.page.mouse.move(start.x, start.y);
    await this.page.mouse.down();
    await this.page.mouse.move(end.x, end.y, { steps: 8 });
    await this.page.mouse.up();
  }

  /** Sends a command to the engine the editor is on, as another client of it. */
  async query(command: Command): Promise<ResponseBody> {
    const url = this.#connected ?? this.#host.stageUrl('game');
    if (url === null) throw new Error('no engine yet: begin with `w.openProject()` or `w.connect()`');
    if (this.#client?.url !== url || !this.#client.client.isConnected) {
      this.#client?.client.close();
      const client = new ProtocolClient();
      await client.connect(url);
      this.#client = { url, client };
    }
    return this.#client.client.call(command);
  }

  /** The url of a slot the host has started, for a walk that looks at a stage. */
  stageUrl(slot: 'model' | 'effects' | 'game'): string | null {
    return this.#host.stageUrl(slot);
  }

  /** Looks until it sees something; no walk sleeps for a fixed time. */
  async until<T>(what: string, look: () => T | Promise<T>, ms = STEP_MS): Promise<Exclude<T, false | null | undefined>> {
    const end = Date.now() + ms;
    for (;;) {
      if (this.#problems.length > 0) throw new Error(this.#problems.join('\n'));
      const seen = await look();
      if (seen) return seen as Exclude<T, false | null | undefined>;
      if (Date.now() > end) throw new Error(`waited ${ms} ms for ${what}`);
      await sleep(40);
    }
  }

  readFile(relative: string): string {
    return readFileSync(join(this.projectDir, relative), 'utf8');
  }

  async shot(name: string): Promise<string> {
    const path = join(OUT, 'shots', this.#name, `${name}.png`);
    await this.page.screenshot({ path });
    return path;
  }

  answerDialog(answer: DialogAnswer): void {
    this.#host.dialogs.push(answer);
  }

  /** Throws what failed the walk, once the page has had a turn to report it. */
  async settle(): Promise<void> {
    await this.#page?.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => setTimeout(done, 0))));
    if (this.#problems.length > 0) throw new Error(this.#problems.join('\n'));
  }

  /** Fails the walk for what it announced and never happened. */
  unused(): void {
    const left = [
      ...this.#expected.filter((e) => !e.seen).map((e) => `the refusal \`${String(e.pattern)}\` never showed`),
      ...this.#host.dialogs.map((answer) => `no dialog took the answer ${JSON.stringify(answer)}`),
    ];
    if (left.length > 0) throw new Error(left.join('\n'));
  }

  async failure(error: unknown): Promise<Error> {
    const shot = await this.shot('failure').catch(() => null);
    const engines = this.#engines.map((e, i) => `--- engine ${i + 1} ---\n${e.output().slice(-3000)}`).join('\n');
    const first = error instanceof Error ? error.message : String(error);
    const others = this.#problems.filter((p) => !first.includes(p));
    return new Error(
      [first, ...others, shot === null ? 'no screenshot' : `screenshot: ${shot}`, `project: ${this.projectDir}`, engines].join('\n'),
    );
  }

  async dispose(passed: boolean): Promise<void> {
    this.#client?.client.close();
    this.#page = null;
    await this.#browser?.close().catch(() => {});
    await Promise.all(this.#engines.map((engine) => engine.stop()));
    // A failed walk keeps its project to look at.
    if (passed) rmSync(join(this.projectDir, '..'), { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

export function walk(name: string, options: WalkOptions, body: (w: Walk) => Promise<void>): void {
  test.skipIf(options.needsPicture === true && !inject('hasPicture'))(
    name,
    async () => {
      const w = new Walk(name, options);
      let timer: ReturnType<typeof setTimeout> | undefined;
      let passed = false;
      try {
        const limit = new Promise<never>((_, reject) => {
          timer = setTimeout(() => reject(new Error(`the walk did not end within ${LIMIT_MS / 1000} s`)), LIMIT_MS);
        });
        const run = async (): Promise<void> => {
          await w.start();
          await body(w);
          await w.settle();
          w.unused();
        };
        await Promise.race([run(), w.failed, limit]);
        passed = true;
      } catch (error) {
        throw await w.failure(error);
      } finally {
        clearTimeout(timer);
        await w.dispose(passed);
      }
    },
    // Vitest's own limit is the backstop: the walk's says more.
    LIMIT_MS + 30_000,
  );
}
