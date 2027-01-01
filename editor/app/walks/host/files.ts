// `src-tauri/src/files.rs`, `pty.rs`'s file commands and `generation.rs`'s two readers.

import { mkdirSync, readdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, extname, join } from 'node:path';
import type { Commands, HostContext } from './context.ts';
import { check, checkWrite, readText } from './confine.ts';

interface DirEntry {
  relPath: string;
  name: string;
  isDir: boolean;
}

const byName = (a: string, b: string): number =>
  a.toLowerCase() < b.toLowerCase() ? -1 : a.toLowerCase() > b.toLowerCase() ? 1 : a < b ? -1 : a > b ? 1 : 0;

function walk(dir: string, prefix: string, suffix: string, depth: number, out: DirEntry[]): void {
  if (depth > 32) return;
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  const children = entries.filter((e) => !e.isSymbolicLink());
  children.sort((a, b) => Number(b.isDirectory()) - Number(a.isDirectory()) || byName(a.name, b.name));
  for (const child of children) {
    const relPath = prefix === '' ? child.name : `${prefix}/${child.name}`;
    const isDir = child.isDirectory();
    if (isDir || suffix === '' || child.name.toLowerCase().endsWith(suffix)) {
      out.push({ relPath, name: child.name, isDir });
    }
    if (isDir) walk(join(dir, child.name), relPath, suffix, depth + 1, out);
  }
}

const mtime = (path: string): { mtimeMs: number } => {
  try {
    return { mtimeMs: statSync(path).mtimeMs };
  } catch (error) {
    throw String((error as Error).message);
  }
};

let temp = 0;
/** A temp sibling renamed over `path`, so that a reader never sees a half-written file. */
function replace(path: string, text: string): void {
  const tmp = join(dirname(path), `.${basename(path)}.${process.pid}.${temp++}.tmp`);
  writeFileSync(tmp, text, { flag: 'wx' });
  renameSync(tmp, path);
}

const IMAGES: Record<string, string> = { '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp' };

export function fileCommands(ctx: HostContext): Commands {
  return {
    list_editor_dir: ({ path, ext }) => {
      const root = String(path);
      check(ctx, root);
      const meta = statSync(root, { throwIfNoEntry: false });
      if (meta === undefined) {
        throw `cannot list \`${root}\`: it does not exist. Expected a directory of assets — switch project from the title bar.`;
      }
      if (!meta.isDirectory()) {
        throw `cannot list \`${root}\`: it is a file, not a directory. Pass the directory that contains the assets.`;
      }
      const bare = String(ext ?? '').replace(/^\./, '').toLowerCase();
      const out: DirEntry[] = [];
      walk(root, '', bare === '' ? '' : `.${bare}`, 0, out);
      return out;
    },
    read_editor_file: ({ path }) => {
      check(ctx, String(path));
      return readText(String(path));
    },
    stat_editor_file: ({ path }) => {
      check(ctx, String(path));
      return mtime(String(path));
    },
    write_editor_file: ({ path, text, createNew }) => {
      const target = String(path);
      checkWrite(ctx, target);
      mkdirSync(dirname(target), { recursive: true });
      if (createNew === true) {
        try {
          writeFileSync(target, String(text), { flag: 'wx' });
        } catch (error) {
          if ((error as { code?: string }).code !== 'EEXIST') throw String((error as Error).message);
          throw `\`${target}\` already exists — open it instead of creating it; nothing was written.`;
        }
      } else {
        replace(target, String(text));
      }
      return mtime(target);
    },
    write_editor_context: ({ cwd, json }) => {
      const dir = join(String(cwd), '.ludion');
      checkWrite(ctx, String(cwd));
      mkdirSync(dir, { recursive: true });
      replace(join(dir, 'editor-context.json'), String(json));
      return null;
    },
    read_editor_image: ({ path }) => {
      const file = String(path);
      check(ctx, file);
      const media = IMAGES[extname(file).toLowerCase()];
      if (media === undefined) throw `\`${file}\` is not an image the editor shows.`;
      return `data:${media};base64,${readFileSync(file).toString('base64')}`;
    },
    editor_file_size: ({ path }) => {
      check(ctx, String(path));
      return statSync(String(path)).size;
    },
  };
}
