# Contributing

Blazer is an early version, maintained by one person.

**Welcome:** bug reports and ideas, as issues.
**Not for now:** code. Pull requests are closed without review. This may change;
if it does, this page will say so.

## Reporting a bug

- What you did, what you expected and what happened instead.
- The file `blazer report` saves. It says which build and which machine, and
  counts the failures the terminal has seen and the starts that never finished.
  It carries no keys, paths, messages or conversations, and nothing is sent:
  you read it and you attach it.
- Whether it is the web, the terminal or the server.
- The provider and the model, if a model was involved.

If Blazer does not run at all, write your processor, your system and the exact
text the terminal shows. Logs (`~/.blazer/tui.log`, the server's output) can
hold private text: do not attach them whole.

A vulnerability does not go in an issue: see [SECURITY.md](SECURITY.md).

## Suggesting an idea

Say what you are trying to do and what gets in the way today. That helps more
than a finished design.

You are free to fork Blazer and change it under its [licence](LICENSE).
