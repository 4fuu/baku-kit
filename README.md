# Baku Kit

Baku Kit is a planned command-line toolkit and agent skill for building editable 3D assets with [Baku](https://github.com/anomalyco/baku), a headless Blender runtime.

**Status: planning.** This repository contains the [feature roadmap and acceptance criteria](ROADMAP.md). There is no CLI or skill to install yet.

## From a reference image to an editable script

Consider a chair designed from a side-view photo. An agent could build the seat, legs and backrest, then adjust just the backrest against the photo. A local browser viewer would let the user compare two versions from the same angle while the agent works.

Once the user picks a design, the agent could export the supported construction steps as a readable script. Changing the seat width or rewriting the backrest function would produce a new variant. **Code generation only covers operations Baku Kit records and knows how to replay.** Imported meshes remain inputs. Reconstructing their design history is out of scope.

## Where Baku Kit fits

- The agent plans the work, evaluates previews and decides what to change. It can use existing models, textures and motion clips or build missing pieces from scratch.
- Baku Kit will provide a shell interface, one skill, reusable modeling tools and optional generators. It will require neither an MCP server nor an AI provider integration.
- Baku will run separately and handle Blender sessions, geometry, snapshots and rendering. Agents can still use native Baku scripts for fine edits in the same scene.
