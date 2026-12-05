# Project, memory, sessions and workspaces

**Status:** product contract accepted 2026-08-01

This is the public reference for telling apart the things Blazer relates.
`project` and `workspace` are not synonyms.

## The entities

### Project

A project is a durable, isolated entity. It can contain:

- project memory;
- sessions and their operational history;
- the knowledge and the agents bound to it;
- one or more Coder jobs bound to it.

The project is the logical context that the web, the TUI and the Coder share
when they are explicitly bound to the same project.

### Workspace

A workspace is only a `blazer-runner` execution resource. It has a runner id, a
profile, a `WORKSPACE.md`, working files and a lifecycle:

- **ephemeral:** created for one concrete need, and it can be reaped;
- **persistent:** no longer reaped automatically, and it can be reused.

A persistent workspace does not become a project. If it is promoted from a
session bound to a project, it must inherit the binding to that project. A
workspace created outside a project keeps its own scope and does not appear as
an available workspace inside other projects.

The binding must travel with the workspace, not depend on a prompt or on a
naming convention. To keep the runner autonomous, its metadata carries only an
optional `owner_scope`: an opaque string the runner stores and returns without
interpreting it. The runner knows nothing about projects, sessions or
permissions.

The server is what gives `owner_scope` meaning — today it can stand for a
project slug — and what applies authorization. Listing or attaching a workspace
by id must check that the requesting context has the same scope, and must record
the access.

### Session

A session is append-only operational history, usually stored as JSONL. It is not
curated memory, and it must not replace it.

Sessions can belong to a project, but their sync is independent of memory sync.

### Coder

A Coder job can be bound to a project. That binding lets it use the project's
memory and keeps its execution inside a runner workspace isolated for that
project/job.

## Memory

Blazer distinguishes three memory scopes:

1. **Project:** knowledge and decisions shared by the surfaces bound to the
   project.
2. **Surface:** memory owned by one surface (the web, the TUI, the Coder, the
   editor), not necessarily tied to a project.
3. **Global:** cross-cutting memory, used only when something is meant to be
   shared across projects and surfaces.

The binding is explicit and is never resolved by matching names. Projects with
similar names stay different projects until the person links them deliberately.

## Git-style sync

The server can act as a remote for memory and sessions:

- a TUI's project memory can be synced with the web project's memory;
- one session, or a set of sessions, can be synced;
- memory and sessions are selected and synced separately;
- syncing memory does not drag sessions along, and syncing sessions does not
  drag memory along.

The remote link must use a stable identity or a binding the person chose, never
the visible name of a folder as an implicit key.

## Isolation

Isolation applies in two layers:

- the project bounds memory, sessions, knowledge, Coder and the persistent
  workspaces bound to it;
- the workspace bounds execution, the filesystem available and the runner's
  artifacts.

The runner transports `owner_scope` without interpreting it; the server keeps
the relation between that value and the project and is where filtering and
authorization live.

An ephemeral workspace still behaves like any other runner workspace. Promoting
it to persistent must keep the project it came from when there is one, and must
make the scope explicit when there is not.

The absence of this filter is not a missing convenience: a persistent workspace
can hold private repositories, toolchains, artifacts and environment variables.
Listing it or attaching it from another project would be a data leak between
contexts. The stored binding is also what makes it possible to audit which
project and which sessions have accessed that workspace.

## State of implementation

Project memory, its bindings and multi-file sync already have pieces in place.
The runner now keeps `owner_scope` as an opaque value; the server assigns it
when creating or promoting workspaces, filters listing and attaching by session,
and records the access decisions. Old persistent workspaces with no scope are
neither migrated nor exposed to bound sessions.

Coder jobs inherit the project of the session that launches them: their runner
workspace receives the same scope and their memory and knowledge tools point at
the project's memory. The UI for selecting and diagnosing CDP/BiDi drivers is
implemented; the BiDi transport stays separate as backend work.

Implementation sources: `crates/blazer-runner/src/workspace.rs`,
`crates/blazer-server/src/runner.rs`, `crates/blazer-core/src/tools/workspace.rs`
and `crates/blazer-server/src/agentes.rs`.
