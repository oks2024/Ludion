# Shared viewer parts

What every viewer needs, so that each one only draws its asset.

| Part | File | What it is for |
|---|---|---|
| Project files | `projectFiles.ts`, `paths.ts` | Reading a file as text or picture; naming it from the project, the content root or another file |
| Text with lines | `yaml.ts` | Values of a file, and errors that name the line |
| Watched document | `watchedFile.ts` | A read-only document that follows the disk and keeps the last good value |
| Problem bar | `FileProblemBar.tsx` | What is wrong, over the picture |
| Side list | `SideList.tsx`, `sideRows.ts` | Animations, frames or parts |
| Facts | `Facts.tsx` | The right column |
| Used by | `groupUses.ts` | Where the asset is used |
| Place in scene | `placement.ts` | The asset as an object of the open scene, one undo step |

A viewer has three columns: the side list; the picture with its controls, the problem bar over it;
the facts, then "Used by", then "Place in scene".

To see the parts: `npx vite --config src/workspace/viewers/dev/vite.config.ts --port <port> --strictPort`,
then `/viewers.html`.
