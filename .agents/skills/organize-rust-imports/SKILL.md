---
name: organize-rust-imports
description: >-
  Organize Rust use declarations when adding imports, editing Rust modules,
  moving code, or cleaning up a file, diff, crate, or workspace. Require self::
  for bare local module paths, allow super:: at any depth within a component,
  and use crate:: across component boundaries. Group compatible imports.
---

# Rust imports

## Scope

- Follow the user's request and the project's explicit conventions. For a snippet, return a ready-to-use import block. For a preview, show a diff without editing files.
- During a larger task, apply these rules to imports in the modules you touch. For an import-only task, edit only `use` declarations in the requested scope. Do not change project settings, dependencies, APIs, or module declarations to satisfy this style.
- Check the existing diff and preserve unrelated edits. Leave generated code and public re-exports alone unless explicitly requested.

## Choose a path for each import

Resolve each leaf of a grouped `use` separately before regrouping. Identify the importing module, original target, route through any re-exports, local binding, visibility, and conditional attributes. Trace the actual `mod` tree from each crate root. Account for inline modules, tests, `#[path]`, build targets, Rust editions, and conditional compilation.

1. Preserve standard library paths, external crate paths, and absolute paths starting with `::`. Resolve the first segment before deciding that a name is local.
2. **Always prefix bare local module paths with `self::`, including at the crate root.** Given `mod test;`, write `use self::test::Foo;` for `Foo`. The declaration already binds `test`, so never add `use self::test;` in the same scope. Apply the prefix once, including for aliases, groups, and globs. Verify that the binding is unchanged.
3. For other paths within one component, use `self::` to descend from the current module. To ascend, use one `super::` segment per level to the nearest common ancestor, then append the remaining path. Allow any number of levels, even when a crate-rooted path would be shorter.
4. For a dependency on an independent component in the same crate, use `crate::` with the target component's path, even if a single `super::` would reach it. Keep `crate::` for shared names at the crate root.
5. Preserve module bindings, including those introduced by `{self, X}`. For example, `use crate::model;` binds the name `model`. A bare `use super;` would lose that binding. Never introduce a re-export to shorten a path.

## Identify component boundaries

- Inspect the two branches under their nearest common ancestor. Look at type definitions, trait implementations, construction sites, and callers.
- Treat branches that implement parts of one abstraction as internal. A data representation, its parameters, and the implementation of an operation on it often belong together. Use relative paths for internal helpers in the parent module too.
- Treat a dependency between independent components as crossing a boundary, even when a parent module groups them by purpose. Look for distinct responsibilities, separate interfaces, and callers that wire up or use each component independently.
- Sharing a trait, folder, prefix, visibility, or relocation plan does not establish a boundary. If the relationship is unclear, inspect analogous imports nearby. If still uncertain, keep the prefix and organize the unambiguous imports.

## Group imports

- Merge compatible imports with the same first segment into one nested `use` tree. Apply this to existing imports and to examples. Preserve the exact number of `super` segments for each leaf. For example, combine `super::super::config::GlobalConfig` and `super::Resolver` as `use super::{super::config::GlobalConfig, Resolver};`. Remove redundant braces only when semantics are unchanged.
- Put `alloc::` and `core::` in the same first group, in alphabetical order with no blank line between them. Follow it with separate groups for `std::`, other external crates, `crate::`, `super::`, `self::`, and `One`, in that order.
- Keep existing rootless use trees such as `use {foo::A, bar::B};` intact in the final `One` group. A tree with a named root such as `use foo::{A, B};` belongs to its root's group. Never combine unrelated roots to create a `One` group.
- Skip empty groups. Leave exactly one blank line between consecutive nonempty groups, even if an intermediate group is absent. Keep compatible imports within a group together. Follow the project's sorting and line width within each group.
- Respect scope, visibility, attributes, `cfg` conditions, and comment boundaries. Keep aliases, `as _`, globs, traits, macros, and associated comments. Do not remove an import merely because it looks unused.

## Verify

- Compare targets, bindings, scopes, visibility, and conditions before and after the edit. Check that no bare local module paths remain where `self::` preserves resolution. Confirm that another pass would produce no further changes.
- Check for compatible imports that still share a prefix across separate statements. Verify group order and blank lines on a second pass. If rustfmt collapses or reorders the groups, report the conflicting setting. Leave formatter settings unchanged.
- Review the diff. Check formatting with the project's toolchain when available. Avoid unrelated formatting changes. Manual grouping does not require nightly.
- Run `cargo check --all-targets` for the affected project when available. Add `--workspace` for workspace-wide changes. Check relevant feature combinations where practical.
- Report the changes, checks, and any unresolved cases briefly. Distinguish pre-existing failures from regressions. For a standalone snippet, mention any module assumption that affects the result.
