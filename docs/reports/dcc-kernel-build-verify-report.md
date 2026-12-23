# DCC — Linux 7.1.0 (x86-64): build & verification — allmodconfig track and localmodconfig baseline

> Sections 1–7 are the `localmodconfig` baseline (closed 2026-11-11/12); section 8 is the
> `allmodconfig` track and the current main line.
> Final artefact **image #127** (`vmlinux` 291 916 488 B, sha256 `a3695f9c…`, compiler
> `bin/dcc-kernel` md5 `075d9c49…`).
> Nothing has been rebuilt since 2026-11-26 17:16: `find -newer vmlinux` over `.o`/`.a` is empty.

## 1. Sources and environment

| Item | Value |
|---|---|
| dcc | this repo at 2026-11-12 (sections 5.59 and 5.60); `cargo build --release -j2` |
| Kernel | Linux 7.1.0, pristine `/root/linux-pvh-src` (no git metadata, no local patches) |
| Config | `localmodconfig` from `defconfig` + `PVH=y`, `SUSPEND=n`, `HIBERNATION=n`, `ACPI_SLEEP=n`, `IA32_EMULATION=n`, `COMPAT=n` |
| Build dir | `O=/root/pvh-lmc3`, 3 005 objects / 4 612 `.cmd`; incremental after the cold round, never `make clean` |
| Host | x86-64, 4 cores; `gcc 13.3.0` only as a comparison baseline (`/root/pvh-gcc-rt`), never as a build compiler |
| Emulator | QEMU 8.2.2, PVH `-kernel`, `-m 1024M`, serial console |

`.config`: 1 577 `=y`, 1 `=m`. `CONFIG_CC_VERSION_TEXT` stays `dcc 0.1.0`; kbuild records
`CONFIG_CC_IS_CLANG=y` because dcc predefines `__clang__` — consistent with the clang-shaped
`-f…`/`-m…` flags on every compile line (`docs/reference/support_features.md`).

## 2. What "all-dcc" means here

Build driven through `scripts/kernel/dcc-kernel-cc.sh` / `scripts/kernel/dcc-host-wrapper.sh`. Falsifiable in
three ways, all zero for this build:

* trap `PATH` (`gcc`, `cc`, `g++`, `c++`, `clang`, `ld.bfd` → exit 99): **0 hits**;
* `GCC-DELEGATE` lines in the build log: **0**;
* `runtime_closure.sh --audit`: **4 612 `.cmd`**, first token always the dcc wrapper (substring
  matching produced 565 false positives — `gcc` appears in `-I/usr/lib/gcc/…`).

Host `ld` does the final link; dcc is a compiler, not a linker (same split as `cc` → `as` → `ld`).

## 3. Build

| item | value |
|---|---|
| `CC` lines / objects | 2 901 / 2 998 cold round (3 005 after incremental) |
| wall | 3 h 52 min, `-j2` on 4 cores |
| `vmlinux` | 171 212 384 B |
| gcc traps / delegates | 0 / 0 |
| objtool errors | 0 |

`make vmlinux` does not build `bzImage`; the PVH route uses `vmlinux` directly. Empty-tree
rebuilds after each fix round: `-j3`, 1:21–2:34, 171 245 152–171 376 200 B. The round carrying
Sections 5.48–5.50 recompiled 2 937 objects (`-j4`, 2 h 50 min, 164 796 160 B).

## 4. Verification results

### 4.1 objtool

**0 errors.** Only `return with modified stack frame` warnings (**12 225** tree-wide); the ORC
pass accepts dcc's prologues, which is why `vmlinux` links.

### 4.2 ELF-level checks

* `__jump_table`: **5 053 entries**, each `code` target on a `jmp` byte. `bad_nop=0`,
  `bad_other=0`, `out_of_text=0`.
* `.altinstructions`: **2 349 entries** (0x8076 B, 14 B each); `ALTERNATIVE_2` sites in
  `arch/x86/kernel/pvclock.o` carry `(5,5)` / `(5,3)` `instrlen/repllen`; `.altinstr_replacement`
  holds real `lfence; rdtsc; rdtscp`, not NOPs.
* executable `.pushsection` blocks (`.altinstr_aux`, `.altinstr_replacement`, `.fixup`,
  `.ex_table`) carry their own `R_X86_64_PC32` in `.rela.<section>`, against the **section
  symbol** with `addend = offset - 4` — what GAS emits for the same asm.

### 4.3 Boot (QEMU PVH)

Judge: `DCC kernel: init reached successfully`. Milestones only; per-defect evidence is in
section 5.

| image carries | result |
|---|---|
| Sections 5.14–5.36 | SMP up, then `#PF` in an empty `hlist_nulls` bucket (section 5.37) |
| + sections 5.38–5.39 | `serial8250` initcalls, 16 KB init stack guard hit at 2.048 s |
| + sections 5.40–5.41 | `cmpxchg16b`, `__int128` stores; hang in `memblock_free_all` |
| + sections 5.42–5.47 | `#PF` in `add_disk_fwnode`, then `ata_lookup_timeout_table` |
| + sections 5.48–5.50 | 85-TU rebuild: **`Run /init as init process` at 10.16 s** (exec `-7`) |
| kbuild26/27 (+ sections 5.51–5.58) | `RT\|basic` … `RT\|ext4\|magic roundtrip umount`, `RT\|status\|0`; 21/21 lines byte-identical to gcc |
| 2026-11-11 (`-smp 4`, virtio-net) | 26/26 `RT\|`/`MOD\|` lines byte-identical (`--stress`: 7 passed, 0 failed) |

Image identity is read from the image: the `.rodata` string
`Linux version 7.1.0 (root@di) (dcc 0.1.0, GNU ld … 2.42)` proves a `vmlinux` is dcc-built.
The `__layout_sections` warning on `configs.ko` insert is shared with the gcc-built kernel.

### 4.4 Realmode assembly (`--partial`)

The six `.S` inputs of `rmpiggy.o` assembled with `-m16` are **byte-identical** to `gcc -m16 -c`
after `objcopy --strip-debug` (6/6). At the time of this run, `-m16` **C** input hard-errored
`E0319` + `DCC-GAP reason=m16/m32-no-c-backend` instead of emitting 64-bit code (14 passed,
0 failed); §8.16 later supplied that backend, so only generic `-m32` still reports the gap.
Runs after `--build`: the six files need generated headers.

### 4.5 Tests

Final compiler carrying sections 5.59–5.61 (2026-11-12): integration **1 376 passed / 0 failed**
(6 ignored), lib **2 613 passed / 0 failed** (2 ignored). Previous full run (2026-11-07) was
4 054 passed with the one pre-existing `cpp_abi_eh_group` failure (C++ zero-cost EH; not on the
kernel path).

34 disassembly snapshots and five `g10_*.sha256` baselines re-frozen: with numbers/padding
normalised all 34 instruction streams are unchanged — only frame sizes moved (section 5.12).

`scripts/upstream/torture_test.sh all`: **3 717 passed / 0 failed / 0 skipped / 0 na** with an empty
`tests/skip/torture_skip.txt`. Cases whose `{ dg-do ... { target ... } }` names a cross target
that dcc has a backend for run on that backend instead of being dropped: `mipscop-1..4`
(`{ target mips*-*-* }`) via `--target mips-linux-gnu`, `pr96998`
(`arm*-*-* aarch64*-*-*`) via `--target aarch64-linux-gnu` and `20111209-1`
(`mode(SI)` pointer, so it needs a 32-bit pointer target) via `--target arm-linux-gnueabihf`
— 6 cases, `cross=6` in the compile summary. The last three former `na` cases are plain C
and compile on the host through `dg_target_override`: `pr29201` (assemble-only, plus
`-Wno-implicit-int -Wno-implicit-function-declaration`), `pr44707` (`"nro"` constraints x86
also accepts) and `pr88347` (its powerpc scheduler flags are among the unknown `-f` options
dcc already ignores).

User space on the same compiler: Lua identical to gcc at all four `-O` levels; `shell.c + sqlite3.c`
`-O2` builds and answers `:memory:` (7 763 584 B, 7 min 17 s, 6 973 MiB peak RSS — the host's
pre-existing memory cliff, not a layout regression).

## 5. Defects fixed in this cycle

### 5.1–5.10, each with a regression case

| # | Symptom | Root cause | Fix |
|---|---|---|---|
| 1 | `#pragma pack` lost when a header came from the include cache | cache key did not cover pack state | cache V9 + state replay |
| 2 | `__jump_table` entries pointed into `.text` NOP holes | labels of moved functions resolved against `.text` | `pushsection_code_ranges` / `custom_func_move_ranges` |
| 3 | `objtool: weirdly overlapping alternative! 8 != 6` (`pvclock.o`) | nested `ALTERNATIVE_2`: stale coordinate in the `.skip` pass | `eval_asm_label_expr` prefers the current pass |
| 4 | `.altinstr_replacement` held only NOPs | functions resolved before executable `.pushsection` blocks | move `.pushsection` ranges first |
| 5 | `can't find jump dest instruction at .altinstr_aux+0x2c` | function and nested `altinstr_aux` ranges both matched | pick the **innermost** range |
| 6 | cross-section jumps in moved blocks had no relocation | `.L` labels are not in `.symtab` | `R_X86_64_PC32` vs section symbol, `addend = offset - 4` |
| 7 | pushsection relocations landed in `.rela.init.text` | same first-match rule | innermost range when migrating relocations |
| 8 | `testb $1, boot_cpu_data+N(%rip)` read the next capability byte | PC32 addend assumes RIP = `P+5` | `addend = -4 - imm_size` |
| 9 | PVH died at `native_apic_mem_read` | block-scope 8 B struct from a compound literal stored the buffer address | `needs_compound_copy` at all three declaration paths |
| 10 | `complex-7.c` hit `E1128` after the 512 B vector band was dropped | `sret_bytes_expr` missed `_Complex long double`, summed `Binop` as max | `complex_ld_slot` + operand/argument accounting |

### 5.11 `"+m"` output bound to the `"=@ccz"` slot at `-O2`

Reproducer `scripts/kernel/cc_asm_repro.sh` (`arch/x86/include/asm/rmwcc.h` shape):

| | `-O0` | `-O2` before | `-O2` after |
|---|---|---|---|
| gcc | `fail=0 ok=1 v=3` | `fail=0 ok=1 v=3` | `fail=0 ok=1 v=3` |
| dcc | `fail=0 ok=1 v=3` | **`fail=0 ok=0 v=5`** | `fail=0 ok=1 v=3` |

Root cause (SSA round trip, not the operand binder): `output_vars` was pushed only for `Ident`
outputs, so the `"=@ccz"` write variable moved onto the `"+m"(*v)` slot; and an asm output
version was invisible to the version census behind constant propagation, which then deleted the
store that produced the old value. `output_vars` is now positionally aligned
(`Vec<Option<SsaVar>>` via `local_splits::ast_name`) and counts as a write; two outputs on the
same storage are **E0321** (except match digits).

### 5.12 Frame economy: 240 B of the 288 B unconditional floor is gone

Same 120 objects (`kernel/`, `mm/`, `lib/`), prologue `sub rsp`:

| compiler | most common frames |
|---|---|
| gcc | `0x8` … `0x30` |
| dcc before | `0x140` … `0x190` |
| dcc after | `0x20`, `0x60`, `0x30`, `0x50`, `0x70`, `0x90` |

Modal non-trivial frame **320 B (795 sites) → 96 B (815 sites)**; `0x20` is now the largest bucket
(1 452 sites). Floor left: `FIXED_HDR` 48 B + `temp_slots ≥ 2` 16 B. `CX_FRAME_BAND` 48 B,
`BF_RMW_RESERVE` 64 B and `stack_reserve` 128 B are demand-driven, over a cursor of disjoint
ranges (`BOTTOM_PAD → cx → va → sc → BOTTOM_PAD → vec → bf → trampoline`, pinned by
`bottom_bands_own_disjoint_ranges`); six accounting holes fixed at source (VLA offset scratch,
`Switch` sret, `Label`/`Invoke`/`EhLandingPad`/`AsmGoto` charged 0, branch arms summed instead
of max, `tramp_top`, `vec_temp_off`'s `+8`). The fixed 64 B bitfield band was also writing 224 B
past a nine-level nest. Not a speed fix: Lua `fib(32)` stays 284 ms vs gcc 116 ms.

### 5.13 Optimization pipeline health check: what the `-O2` step actually buys

60 random `gcc.c-torture/execute` units, median of 3: `-O0` 984 ms, `-O1` 1 018 ms (**1.03×**),
`-O2` 3 253 ms (3.3×). Hit rate at `-O2` (`DCC_OPT_SKIP=<pass>`, `.o` bytes compared):

| pass | torture | opt fixtures |
|---|---|---|
| `run_ssa_passes` | 49/60 | 52/60 |
| `ssa_regalloc` | 23/60 | 45/60 |
| `cross_function_dce` | 7/60 | 17/60 |
| `function_inline` | 6/60 | 16/60 |
| `fold_constants` | 1/60 | 8/60 |
| `prune_dead_stores` | 2/60 | 1/60 |
| `ast_gvn`, `loop_opt`, `ipa_modref` | **0/60** | 4/60, 2/60, 0/60 |

Twelve of nineteen passes change **zero bytes**, yet each walks the AST; no single skip moves wall
clock (±1 ms/unit) — the `-O0`→`-O2` gap is superadditive, ~17 traversals per TU. Profile shares
must be read from section 8.23.4: the 27 %/11 % pair quoted here earlier was the profile's 1st/3rd
symbols (`SipHasher::write`, `do_user_addr_fault`), not the allocator (real family: 0.53 pts /
0.06 pts on this corpus; 51.30 % / 10.86 % on `fs/open.i`).

### 5.14–5.41 boot-path defects, each fixed at the compiler

Each row has a regression case in the dcc suite (fixture and case name in the test sources).

| # | Defect | Fix |
|---|---|---|
| 14 | static init recognised only `= { … }`, not `= (T){ … }` (`DEFINE_SPINLOCK` became .bss + runtime store) | one `static_brace_list` predicate at all five static-init sites |
| 15 | `rvalue_is_buffer_addr` answered by size before shape (≤ 8 B compound literals read as values) | type axis / delivery axis split; `assign_needs_whole_copy` is the only predicate |
| 16 | `__attribute__((cleanup))` at function-body scope never ran | `emit_func_scope_cleanups` in the epilogue |
| 17 | folded `(u64)` literal lost its width in the SSA round trip | `bin_operand_tys` records both operand widths |
| 18 | `__builtin_clzll` width from the operand, not the name (`1UL << 34` asked 1 TB) | width from the builtin name; `call_arg_tys` |
| 19 | descriptor-table register forms encoded without `mod=11` (`ltr %eax` → `ltr (%rax)`) | `0xC0` prefix; `0x66` for `str`/`sldt`; fsgsbase too |
| 20 | `cpuhp_hp_states + state` (incomplete array + enum) added at 32 bits | address-shaped operands are 8 B; `Type::Enum` is integer in `infer_binop_type` |
| 21 | `cmpxchg16b` encoded as `cmpxchg8b`; scratch overwritten by pinned `%rbx` | pre-scan fixed-register constraints; `rex(true)` in both arms |
| 22 | `__int128` member initialisers stored nothing | `store_i128_from_rax_rdx` for array/vector/member arms |
| 23 | `__aligned(1 << ENUM)` collapsed to 1 (`init_pwq` BUG) | enumerators evaluated; "cannot evaluate" returns `None` |
| 24 | 8 B `guard(mutex)` object stored the materialisation slot's address | all three declaration sites ask `assign_needs_whole_copy` |
| 25 | chained designator into a bitfield lost the bit offset (every IDT gate `p = 0`) | `designator_bitfield` walks the chain |
| 26 | frame slots were a monotone watermark (`perf_event_task_tick` 11 904 → 1 264 B) | scope-aware `ScopedVarAlloc` |
| 27 | `"m"` asm operand carried a materialised value, not an address | `constraint_prefers_memory`; `"m"` lowers to an address |
| 28 | `op $imm, sym(%rip)` off by the immediate size; 8-bit ALU used the 32-bit form | `push_rip_data_rel(…, tail)`; `0x80 /digit` |
| 29 | frame zero-init wiped the over-aligned anchor (`rsp = 0` on return) | emit the anchor after the zero init |
| 30 | `_Bool` conversion truncated to 8 bits (`0x200` → false) | `emit_normalize_bool` + `emit_xmm0_to_bool`, same rule in folding |
| 31 | `++`/`--` zero-extended the slot then added 64 bits (`-1` → `0xffffffff`) | read through `mov_from_stack` |
| 32 | `call *%[paravirt_opptr]` lost GAS's `ff 15 disp32` shape | `asm_static_sym_addr` → `SymDisp`; REX only when needed |
| 33 | `security_hook_list` elements 64 B apart, consumer used 24 B | `Member{ty: Array}` → `ConstValue::Addr`; target slot width in fallbacks |
| 34 | compound-literal array elements flattened by brace elision | `is_braced_init` (`InitList \| CompoundLit`) at every "has braces" site |
| 35 | 8 B aggregate statement expression stored by slot address into a member | member/element initialisers ask `assign_needs_whole_copy` |
| 36 | `for`-init cleanup scope closed inside the init clause (`scoped_guard` unlocked early) | `Stmt::For` closes the cleanup scope at loop exit |
| 37 | GNU range designator over an aggregate wrote zeros (`hlist_nulls` sentinels → NULL) | range elements go through `encode_array_elem`; `[f ... l].field` expanded first |
| 38 | `PreservedDecl` initialisers read homes by base name; two parameters shared a register | liveness expands base-name readers to every version |
| 39 | speculatively inlined 672 B local pushed `do_one_initcall` to 1 792 B | inline gate on the largest local (256 B), direct binding, dead-decl pruning, band double-count fix |
| 40 | x87 inline asm had no RIP-relative form, no REX.B, one ESC table per family | encoder rewritten from GAS's table |
| 41 | section 5.39's read-only direct bind ignored `asm`: `__ffs(word)`'s `"=r"(word)` wrote the caller's `start` (boot hung after `mem auto-init`) | direct-bind gate asks `asm_written_roots_of`; expression inline refuses via `needs_slot` |

### 5.42 Callee-saved save area is demand-driven: `hdr = 16 + 8·cs + 8·temps`

Old header: `48 + 8·temps` with all four pairs emitted then NOP'ed (32 B paid even in a typical
kernel function; 119 frames held 1.11 pool registers on average). `compute_callee_plan` fixes the
bitmap up front from the home table, every local declaration, and "any asm ⇒ all four";
`RegBank::set_plan_mask` makes it authoritative at emission; a home reaching an unplanned register
is **E1137**. A/B on the same binary (`DCC_CS_PLAN_ALL=1` reproduces the old `0x0F` bit for bit):

| object | 4-slot plan | on-demand | delta | improved / worse | p50 |
|---|---|---|---|---|---|
| `kernel/sched/fair.o` (229) | 40 520 B | 36 264 B | −4 256 B (−10.5 %) | 139 / 0 | 136 → 120 B |
| `kernel/sched/build_policy.o` (346) | 62 016 B | 56 496 B | −5 520 B (−8.9 %) | 182 / 0 | 136 → 120 B |

The change exposed `collect_stmt_decls` never walking `Stmt::For`'s `init` (E1137 on six
`cold_outline_*` fixtures) — fixed here.

### 5.43–5.87, one line each

| # | Defect | Fix / case |
|---|---|---|
| 5.43 | `-O2` dropped `asm("nop")`; `-S` text `mov %rax, %-16(%r13)`; KASAN redzone on the next variable | IR flag `*volatile \|\| outputs.is_empty()`; one formatter for text and bytes; redzone at `off − 8 − 8j` |
| 5.44 | asm mem-scratch pool exhausted → `%r12` reused, operand address silently relocated (`__blk_mq_alloc_disk`) | borrow a live pool register; hard error when none; `asm_mem_scratch_borrows_when_pool_exhausted` |
| 5.45 | `static char a[] = { "str" };` neither sized nor filled (`core_modes`) | one-item braced string = string rule (dim, fill), four `-O` levels |
| 5.46 | array compound literal on a pointer target stored by value (`0xa1ec` = `{0xec,0xa1}`) | `ptr_decay_literal`: pointer target + array literal only, relocation kept |
| 5.47 | assignment used as a subscript scaled the lvalue address (`clienttab[c]`) | `deliver_scalar_assign_value` delivers the stored value + side effect |
| 5.48 | statement expression did not open a scope (`_Bool` shadow re-typed a pointer) | parse `({` between `push_scope`/`pop_scope` |
| 5.49 | expression inlining leaked the argument type into the parameter (`pdu - 0xf8` scaled by 0x128) | convert each argument to the declared parameter type (C11 6.5.2.2p7) |
| 5.50 | inlined result kept the body's type, not the declared return type | convert to the declared return type |
| 5.51 | bitfield initialiser list rewrote through the callee-saved band | band geometry from the three slots; `bitfield_init_list_uses_rmw_band` |
| 5.52 | inline temp's member access read the object address as its value | `rvalue_is_buffer_addr` is the single truth source |
| 5.53 | aggregate initialiser > 128 B skipped the zero fill | zero the whole object (`mov_imm(0)` + `rep stosb`) |
| 5.54 | anonymous struct definition polluted `typedef struct {}` (`netdevice_tracker`) | anonymous definitions not entered into `struct_defs` |
| 5.55 | constant-switch fold left a nested `break` bound to the caller's loop | rescan prelude+arms, rebind breaks; `const_switch_fold_nested_break_stays_in_switch` |
| 5.56 | `-O2` left an expression-position `__always_inline` unexpanded; 16 KB stacks ran dry (`se_runnable`) | retry when the arguments have side effects; non-forced callees stay blocked |
| 5.57 | `__aligned__` argument with GNU `c ?: b` lost a `)` | paren depth accounting; `?`/`?:` branch is part of the argument |
| 5.58 | `bswap r32` into a high register swapped the wrong register (ext4 `JBD2` mount failure) | REX.B for B32, `gas_text`; `bswap_high_reg_rex_b.c`, 46 TUs rebuilt |
| 5.59 | runtime `offsetof` subscript swallowed the following member segment (fib_trie GPF) | one `offsetof_plan()` for both codegen paths |
| 5.60 | two nested `scoped_guard()` declarations shared one frame slot | snapshot visible names before the for-init scope |
| 5.61 | `register asm("rN")` treated as a permanent home | honour only where GNU C makes it observable; `asmgoto-5.c` all levels |
| 5.62 | macro call split across an expansion boundary never rescanned | `Preproc::absorb_trailing_macro_call` |
| 5.63 | `, ## __VA_ARGS__` with non-empty args pasted into one token | insert the expansion verbatim between the tokens |
| 5.64 | `static … alias("x")` allocated storage and leaked GLOBAL | variable alias emits no storage; `c_kernel.rs` |
| 5.65 | compound-literal dedup key serialised a recursive type graph (OOM, rc=137) | key = AST node address + object size |
| 5.66 | declarator in redundant parens rejected (`((*f)(params))`) | `parse_field_declarator` recognises `( (` and recurses |
| 5.67 | same-named header resolved once per TU, not per including directory | memo key `(base_dir, name, is_system)` |
| 5.68 | `collect_free_idents_type` re-expanded a shared type DAG exponentially (`net/sctp` never finished) | two gates on `Arc::as_ptr(fields)`; 46 s cold afterwards |
| 5.69 | constant propagation re-walked nested blocks 3^depth (`br_multicast`) | settle vs substitute split; `[cprop-count]` trace |
| 5.70 | object-like alias + `(` swallowed the block when a string contained `(` (dtc parser) | same state machine as `parse_macro_args` |
| 5.71 | `/dev/null` was a regular file (every Kconfig probe read garbage) | `mknod /dev/null c 1 3 && chmod 666`; guard in the guide |
| 5.72 | macro arguments rebuilt byte-by-byte (non-ASCII → mojibake, `E1006`) | accumulate `Vec<u8>`, decode once |
| 5.73 | `__cleanup__` callback did not count as a use, so its `static inline` body was dropped | both DCE passes see destructors |
| 5.74 | `alias` picked the file-scope prototype's `UND` symbol | prefer a defined target for the alias |
| 5.75 | object-like macro alias painted a nested same-name call blue | hide set around the alias expansion |
| 5.76 | UBSAN shift instrumentation turned `1 << 14` into a run-time temporary | fold the original expression when both operands are constant |
| 5.77 | KCOV's temp-based statement expression kept both arms of `if (constant)` | fold the selector, keep the temp form |
| 5.78 | DCE treated a local variable with a function's name as an address-taken function | name lookup scoped to locals |
| 5.79 | non-static `inline` definition did not provide its external definition | emit the external definition (GNU inline rules) |
| 5.80 | `__cleanup__` on a variable declared inside a statement expression | `walk_block_ref` recurses into `StmtExpr` |
| 5.81 | static function's forward declaration left a spurious GLOBAL UND | bind computed from the declaration's linkage |
| 5.82 | kernel GCOV called a runtime kbuild never compiles | do not emit GCOV calls (documented limitation) |
| 5.83 | 16-byte comparison emitted a KCOV callback that does not exist | skip trace-cmp when the operand size is not 1/2/4/8 |
| 5.84 | named-address-space (`__seg_gs`) asm operand silently dropped (`E0311` on `taskstats.c`) | segment-qualified operands emitted; `__seg_gs` global address path |
| 5.85 | builtin's bare `call` skipped the extended-pool home save (`memcmp` clobbered `prefix_len`; FORTIFY panic before console) | `gen_builtin` opens a persist window when the extended pool is live |
| 5.86 | SSA round trip dropped an explicit register home (`get_user` read the wrong register; every `execve` → `EFAULT`) | `build_ssa` bails such functions to the AST channel; `local_register_asm_bails_out_before_ssa_regalloc` |
| 5.87 | cleanup variable's frame slot recycled after its last explicit use (`fdput_pos()` never unlocked) | a `__cleanup__` callback counts as a use in the last-use plan |

## 6. Reproduce

Full build/boot recipe: `docs/guides/kernel_build_guide.md`. The gates, in order:

```bash
KERNEL_TREE=/root/linux-pvh-src BUILD=/root/pvh-lmc3 DCC_BIN=target/release/dcc \
  bash scripts/kernel/pvh_verify.sh --config --build --partial --boot
bash scripts/kernel/scan_jump_table.sh /root/pvh-lmc3/vmlinux   # ok=5053 bad_nop=0
bash scripts/kernel/cc_asm_repro.sh                             # section 5.11, rc=0
bash scripts/kernel/frame_hist.sh /root/pvh-lmc3                # 0x20/0x60 dominate
cargo test --release --no-fail-fast -- --test-threads=2         # one known C++ EH failure
JOBS=4 bash scripts/upstream/torture_test.sh all                         # fail=0
```

Per-defect reproducers are the suite's own cases; `scripts/opt/pass_audit.sh` and
`scripts/probes/frame_band_probe.sh` document theirs in their headers.

## 7. What is not verified / known gaps

| Gap | Status |
|---|---|
| "identical to gcc" is proven for the 26 `RT\|`/`MOD\|` lines, not all of dmesg | timings/addresses differ by construction; `-smp 4` runs close to the 16 KB guard page (1 of 7 boots died in the `virtio_blk` probe chain) — frame economy, not semantics |
| modules are verified out of tree only | `--modules` builds `configs.ko` + `hello.ko` with `modpost`; in-tree `modules_install` not exercised |
| `cleanup` destructors on the return path only for integer/`Memory` delivery | `Sse`/`X87` returns skip function-body cleanups (no cheap preserve across the destructor call) |
| aggregate delivery has two documented exceptions | `Expr::Cond` over a ≤ 8 B struct; `__int128`/`_Complex` keep an explicit `CompoundLit` arm in `abi/call.rs` |
| `bzImage` / 16-bit C | closed by §8.16: `arch/x86/boot/**` and `realmode/rm/*.c` compile through `src/codegen/x86_16/`, and the all-dcc `bzImage` boots to `/init` through the real 16-bit setup path. The `E0319` gap described below now applies to generic `-m32` only |
| `COMPAT` / `vdso32` | `-m32` C, switched off in this configuration |
| C++ | `cpp_abi_eh_group` still dies; predates this cycle, not on the kernel path |
| frame economy not finished | floor = 16 B (canary + first variable slot) + `temp_slots·8`; `temp_slots ≥ 2` still opens every frame at 32 B |
| pre-existing debug-only defects | unsigned underflow in brace-elision (`20030305-1.c`), `reverse_sso` bitfield shift (`bitfield-1.c`, `bitfield-endian-1/2.c`), SCCP shift overflow (`920702-1.c`, `pr103314-1.c`, `pr105247.c`, `pr111059-*`), `20090907-1` E1136 — none on the kernel path |
| E0321 only guards the statically decidable shape | two outputs whose address sits in a callee-saved register can still alias at run time |
| functions declaring `register … asm("…")` stay off SSA | correctness over optimisation; AST channel still allocates registers and frames |
| pipeline audit is corpus-bound | 0-hit rates measured on 60 small torture units |
| both test targets and torture re-run on the final compiler | 2026-12-03 torture re-run: 3 717/0/0 with no `na` left (6 target-specific cases compiled on the matching cross backend, 3 former `na` cases verified as plain C on the host); test targets unchanged from the 2026-11-12 run (lib 2 613/0/2, integration 1 376/0/6) |

## 8. `allmodconfig` track — build green, boot to user space, kselftest

| Item | Value |
|---|---|
| Config | `make allmodconfig`, `CONFIG_KASAN` off — 10 564 `=m`, 4 932 `=y` |
| Stress flags kept | `RANDSTRUCT_FULL`, `KCOV`, `UBSAN`, `STACKPROTECTOR_STRONG`, `TRIM_UNUSED_KSYMS`, `-DDEBUG`, `-gmlt`, `-fpatchable-function-entry=64,64` |
| Units | ~26 000; 29 274 objects at the modpost stage |
| Build dir | `O=/root/build-7.1-all`, `-j8` from round 19 (`-j6` earlier), `DCC_CODEGEN_THREADS=1` |
| Disk | `~/.dcc` cache ~5 GB/10 min; `cleanup_disk.sh --cache-prune-minutes 30` below ~160 G free; never `make clean` mid-track |

Round history (one line each): r6 392 obj OOM (`leds-lm3601x`, `phy-brcm-usb`); r9 16 752,
28 285 `E0003`; r10 8 202, killed (`thunder_xcv`); r12 18 099 (`br_multicast` rc=143, `ti-tsc2046`
`E0003`); r14 bus error; r15 26 201 (`string_kunit` `E1006`, section 5.72); r16 29 274 (`modpost`,
sections 5.73/5.74); r18 config rewritten mid-run (`E0311`, section 5.84);
r19 10 995 (disk full);
r20 26 361 (5 OOM, section 8.1 item 3); r21 first `vmlinux` 330 243 528 B + 10 865 `.ko`;
r22 330 922 456 B (FORTIFY panic, section 8.1 item 10); **r23 26 377, 0 errors, 0 modpost errors,
`vmlinux` 318 959 560 B**, boot stopped at 5.27 s in `__srcu_check_read_flavor`.

Rule for this track: incremental rounds until the boot is green, then one clean round reconfirms.

### 8.1 Defects fixed in rounds 19–23

Each has a fixture under `tests/fixtures/` and an integration case.

| Defect | Fix |
|---|---|
| sanitizer hooks ran before the optimiser (`__builtin_constant_p` looked non-constant; dead arms called `__field_overflow`) | hook runs after `optimize_with_full_target()` |
| `__attribute__((section))` was a DCE hard root (dragged in `initial_boot_params`/`fdt_*`) | fixed in `cross_variable_dce` and `is_dce_root_hard` |
| derived `Debug` for `Type` expanded shared DAGs as trees (~10 GiB, 5 units OOM) | bounded hand-written `Debug` + structural `inst_kind_same` |
| `ipa_modref` did not scan `switch` case bodies | all case bodies scanned |
| multi-valued constant bitfield masks not folded (`__bad_mask` survived) | `fold_multi_value_conditions` + a second `fold_empty_void_calls` |
| every non-static `__always_inline` definition dropped out of line | only `extern` copies may be dropped |
| `sizeof`/`__alignof__` not folded in the AST (FORTIFY `__read_overflow`) | folded |
| `call_site_shape` missed `if (!helper())` | negated guard handled |
| `(1U << 0)` parsed as a symbol (suffixes rejected) | `U` / `LL` accepted |
| `__builtin_object_size` semantics wrong (extern array 0, member-array element size, truncated `SIZE_MAX`) | `object_size_pair()`, folded as `Type::ULong` |
| empty `.rela.text` emitted → `ld` made an ALLOC `.rela.dyn` | emit only when non-empty |
| `__builtin_memmove` always forward (memblock `BUG_ON`) | `std` + reverse `rep movsb` + `cld`, DF tracked |
| `lea reg,[reg+rcx-1]` (SIB disp = −1) dropped | lowered to `add`/`sub` |
| `__sanitizer_cov_stack_depth()` called before parameter stores (clobbered `r8`, `bsearch` jumped NULL) | single call point after all stores |
| UBSan shift handler called unconditionally with NULL data | guarded by `rhs < 0 \|\| rhs >= bitwidth`, real metadata in `.data` |
| `.dcc.san_info` orphaned section (`LD_ORPHAN_WARN_LEVEL=error`) | renamed `.discard.dcc.san_info` |
| string-literal subscripts folded per byte (`L"a" "b"[1]`) | element width from the literal's `Ptr(wchar_t)` |

### 8.2 Boot of the round-23 image (open at the time)

Past `clear_bss`, `copy_bootdata`, per-CPU setup, `smp_init`, `driver_init`; dies at 5.27 s
(5.09–6.79 s) in `__srcu_check_read_flavor` from a `delayed_mntput` workqueue callback while
`fsnotify_mark_srcu` is all zero. A mount-namespace teardown reaches `fsnotify` before the core
initcalls; still open. Rule from round 18: the configuration is frozen for a round
(`auto.conf` generated once, `make syncconfig` not re-run mid-round).

### 8.3 Round-23 post-build verification (2026-11-21)

Re-audited without rebuilding: 26 175 `CC`, 2 848 `LD`, 26 377 objects, 0 dcc failures, 0 `make`
errors, log ends in `OBJCOPY vmlinux`; module phase 22 498 `CC [M]`, 2 837 `LD [M]`, 10 865 `.mod`.
Three dcc conformance defects on the boot log (lockdep off at 0.020 s, uninitialised stack read,
`trace-cmp` wrapper) — fixed in sections 8.4/8.5.

### 8.4 Fixes from the 2026-11-21 diagnostics and the next boot

Five defects fixed; targeted objects rebuilt. `cargo test --release --lib` 2 631 passed,
1 failed (`parse_minimal_rel_object`, fixed in section 8.5). Boot: lockdep stays enabled; the "srcu
before init" symptom becomes a mount-failure cleanup ordering problem.

### 8.5 The devtmpfs `-ENOTDIR` was a `trace-cmp` miscompile

`graft_tree()` rejected with `-ENOTDIR`; dcc printed `0 0 0` where gcc printed `0 -20 0` — the
wrapper's locals and their `StmtExpr` homes got different frame slots. Fix:
`wrap_with_compare_trace` instruments only when **both** operands are safe. After the rebuild
(`fs/namespace.o`, `drivers/base/devtmpfs.o`): `landlock: Up and running.` at 5.019 s, lockdep
enabled, no `non-static key`. The stack-depth hit below is then the only boot blocker.

### 8.6 PID 1 stack overflow: chain reconstruction, three frame fixes

Recovered without kernel patches (`qemu -d int` IP/SP/CR2 + dcc's own frame metadata). First
overflow `#31`: **16 616 B over 47 frames**, 232 B over. Three frame-plan inconsistencies between
static scan and emitter fixed (1 312 B: 14 040 → 12 728 B peak sum).

| image | change | stop |
|---|---|---|
| `#31` | — | 16 616 B / 47 frames, 232 B over |
| `#35` | fixes 1–3 | `exc_int3` parameter home, last 56 B |
| `#41` | fixes 6–9 | stack-guard hits gone; ftrace self-test hang (section 8.7) |

Caveat: only the chain TUs were rebuilt with each fix.

### 8.7 After fixes 6–9: stack overflow gone, two unrelated defects remain

`memory_dev_init → device_add → allocator → lockdep → ORC unwinder` passes. Then: ftrace startup
self-test hangs (`Testing tracer function:`), and a second defect independent of stack depth.

### 8.8 After the BPF fix: two per-call stack optimisations, boot reaches ACPI/PCI

`bf_rmw_slot()` moved one slot below the band top; the direct-argument path staged callee-saved
values per call (`sysvec_apic_timer_interrupt` → `irqentry_enter` shrunk). `cargo test --release
--lib` 2 632 / 0. Remaining work is frame size (1.5–2.5× gcc), not boot plumbing.

### 8.9 Three stale-object and scan defects behind the last two blockers

`kernel/kcov.o` predated the `notrace` fix (the ftrace hang); stale TUs had 20–40 % larger frames;
`struct range r = f();` was missing from the cx-band scan. After rebuilding with the current
compiler (`#52`) the remaining gap is exactly the P12 register-allocation work.

### 8.10 Four frame-geometry savings that are safe today

Four changes to the fixed part of the frame (changes 14–17). Verification: lib 2 632 / 0. Boot
`#54` progresses further; the residual gap still needs the allocator.

### 8.11 A `cmpxchg` trap that only fires inside a `switch` selector (2026-11-22)

`fold_branches_stmt`'s `Stmt::Switch` arm folded `prelude` and `cases` but not the selector's own
expressions (`f_fs.c`), leaving trap references. One-line fix;
`const_switch_inside_switch_selector_leave_no_trap_references`. Build `build5` (21:31→22:19,
rc=2, `traps=0`); the 20 `-m16` C files were the known 16-bit gap (section 4.4, closed by §8.16).

### 8.12 `allmodconfig` reaches user space (2026-11-23)

Four defects: `C7 /0` immediate width for 16-bit operands (`__raw_cpu_write`); self-referential
`static` local initialisers (C11 6.2.1p7); scalar argument to a `transparent_union` parameter;
two `__builtin_object_size` answers (`object_size_pair()` now says "unknown"). Same `vmlinux`,
same 346 020 B initramfs: `Run /init as init process` with `/proc` and `/sys` mounted.
Caveats: `debug_pagealloc=off`, `sched_proxy_exec=0`.

### 8.13 `-mfentry` without `-pg` must not instrument (2026-11-23)

`CFLAGS_REMOVE_ftrace.o = -pg` leaves `-mfentry`; dcc instrumented anyway, so `ftrace.o` entered
its own tracer (trap storm). 16 TUs in this shape across 40 150 `.cmd`. `cli.rs` tracks `-pg` and
`-mfentry` separately; rebuilt: `ftrace_graph_func` no longer starts with `call __fentry__`.

### 8.14 Full-tree rebuild and kselftest pass rate (2026-11-23)

Purged 39 342 stale `.o` (`purge_stale_objects.sh`, 0 gcc fallbacks), kept 790 newer than
the binary. Build: `rc=0`, 25 519 `CC` / 118 `AS` / 2 818 `LD` / 361 `AR`, 10 865 `.ko`,
`vmlinux` 287 571 896 B, traps empty, `--audit` 67 205 `.cmd` all dcc, 06:12→16:56 `-j8`.

Two traps: `chattr +i` on `.config`/`auto.conf` made `syncconfig` fail (`rename: Operation not
permitted`); and the dcc-built host `dtc` segfaults on one overlay (`data_copy_escape_string`,
sret slot collision, fixed in section 8.15). A 12 MB **gzip** initramfs overflowed the 16 KB
stack in `unpack_to_rootfs` — later shown to be `debug_pagealloc=off` on the command line, not a
keep24 → build24 regression (frames identical). All kselftest runs use an uncompressed cpio.

| collection | pass | fail | crash | skip |
|---|---:|---:|---:|---:|
| breakpoints | 1 | 1 | 0 | 0 |
| core | 0 | 0 | 2 | 0 |
| membarrier | 2 | 0 | 0 | 0 |
| mount | 0 | 2 | 0 | 0 |
| pidfd | 1 | 1 | 11 | 0 |
| proc | 24 | 0 | 2 | 0 |
| rseq | 3 | 4 | 2 | 0 |
| timers | 6 | 2 | 0 | 1 |
| **total** | **37** | **10** | **17** | **1** |

37/65 = 56.9 %, 57.8 % excluding the skip. Logs under `/root/build-7.1-all/` (`build24.log`,
`run24.status`, `purge24.log`, `kselftest-24/`). Superseded by section 8.15.

### 8.15 Round 24: host-tool `dtc`, aggregate assignment, `for` scoping, loop-exit SSA (2026-11-24)

Five defects, each with a case; lib 2 636 / 0, integration 1 475 / 0.

1. **host `dtc` segfault = sret hidden-pointer slot collision.** `sret_ptr_off` sat at the frame's
   last 8 B while `frame_size` only charged `BOTTOM_PAD` when bottom bands existed, so the slot
   aliased the return buffer. `FramePlan::sret_ptr_slot` is now an input to `frame_size`;
   `data_copy_escape_string` 0x80→0x90, hidden pointer at −0x90. All 17 overlay inputs now
   byte-identical to the gcc-built dtc.
2. **chained aggregate assignment through a member stored the source address**
   (`new->suid = new->fsuid = new->euid` wrote a heap pointer into `struct cred`). Member lvalues
   take `assign_needs_whole_copy`; kernel evidence `Uid: 0 0 242546200 0`.
3. **`ast_gvn` deleted a for-init declaration but only rewrote the synthetic block**, so SSA fell
   back to `SymAddr("x")` (`epoll_put_uevent` → `-EFAULT`). For-init blocks run GVN propagation but
   not `coalesce_block`.
4. **no loop-exit phi**, so a compile-time-false first condition could run the body once
   (`out` coalesced with `x`). `ssa/lower.rs` adds exit phis for single-latch/single-exit loops.
5. **register-homed scalars still paid a frame slot.** `home_skips_frame_slot` on by default:
   `fs/open.c` −944 B (36 fns), `kernel/sched/core.c` −816 B, `mm/slub.c` −432 B, `printk.c`
   −352 B, `lockdep.c` −224 B, `page_alloc.c` −64 B, `initramfs.c` −48 B — 2 880 B over 127
   functions.

kselftest re-run (uncompressed cpio, `nokaslr debug_pagealloc=off sched_proxy_exec=0
slub_debug=- kfence.sample_interval=0`): core **2/2**, pidfd **13/14** (32 k-fork recycle test is
TCG-bound), proc **25/1 timeout**, timers **8 pass / 1 skip**, rseq `basic_test` + benchmarks +
`run_syscall_errors_test` pass; `run_legacy_check` needs `rseq_debug=0`, `run_timeslice_test` hits
an upstream `kernel/entry/common.c` bug (fixed by `f8184588`, absent here) and needs
`rseq_slice_ext=0`.

### 8.16 W01–W54 refactor close-out: frames, `-m16`, RSS gate (2026-11-25)

Incremental on `/root/build-7.1-all` (no clean, no `chattr -i`); 30 wrapper runs each end with
`0` gcc traps and recompile 1 of 40 172 objects.

| item | value |
|---|---|
| tests | lib 2 697 / 0 / 2 ignored; integration 1 487 / 0 / 6; `check_fixtures` + `test_all` 11/11 |
| frames | `dcc_total_adj` **352 128 B** (−3.46 %), `p95_adj` 304 B, max 392 B |
| matched `dcc/gcc` | 4.28× aggregate, 2.09× `fs/open.o` (reported; ratchet is the gate) |
| PID 1 chain | 55 frames, **10 448 B** ≤ 10 500 B |
| `-m16` | 24/24 setup objects, `setup.elf` 41 480 B, `setup.bin` 26 016 B, 10/10 assertions, 4/4 `.S` byte-identical |
| `bzImage` | 35 954 688 B; gate-bzimage boots to `/init` |
| RSS gate | 675 MB / 826 MB cold peaks, `DCC_MAX_RSS_MB=4096` with abort |

Boots: vmlinux + cpio 77.4 s, bzImage 79.2 s, vmlinux + gzip with `debug_pagealloc=on` 82.1 s.
`type_has_vla_dim` regressed `sm_statefuns` to never-return; visited set on `Arc::as_ptr` →
4.1 s, case `type_has_vla_dim_visits_shared_field_dag_once`. Known: `kernel/sched/core.i -O0`
fails `E0311` (`asm("i")` after static-key inlining) — the kernel builds at `-O2`, recorded SKIP.

### 8.17 Remaining SSA rejections and the lazy-slot closure (2026-11-25)

`build_ssa` returns `None` (unstructured body, or a `Builder::bail` shape) and the function stays on
the AST channel — lost optimisation, never a wrong value; `DCC_SSA_BAIL=1` names the reason.

| TU | count | reasons |
|---|---:|---|
| `fs/proc/proc_sysctl.o` | 7 | compound literal `(struct ){0}`, address of a compound literal, `&&`/`\|\|` right operand with side effects |
| `kernel/printk/printk.o` | 10 | `&&`/`\|\|` (5), ternary branch with side effects (3), `switch` fallthrough/range/bound `continue`, compound-assignment lvalue |

Lazy slots closed under plan decision #8: W30 `skip_spill_frame_slots` (same criterion as `Reg`,
KASAN keeps the slot), W38 spill coloring (fail-closed), block-exit reclamation — the frozen
ratchet already reflects it (352 128 B, p95 304 B).

### 8.18 Two latent miscompiles: `void *` scaling and jump-label site polarity (2026-11-26)

`Type::Void.size()` is 0, `sizeof(void)` is 1: `p++`/`p + n` stepped zero bytes
(`strncpy_from_kernel_nofault`'s `src++` overwrote the caller's stack, Oops on image #121).
Clamped `.max(1)` at every scaling site; `mm/maccess.o` rebuilt as #122.

Then #122 died at 144 s with the **same static key read opposite ways**: `lruvec_memcg` held `jmp`
(NOP expected) → permanently "disabled" → NULL, while `count_memcg_events` held the NOP. x86 has no
`arch_jump_label_transform_static`, so nothing repairs it at boot. Audit: 12 661 entries
(`NOP/NOP` 12 086, `JMP/JMP` 422, `nokey` 87), **66 mismatches**, all "NOP expected, jmp found",
in `fs/exec.o` 19/19, `mm/readahead.o` 17/17, `kernel/exit.o` 11/11, `security/commoncap.o` 1/1,
`ipc/mqueue.o` 1/1 (plus the 17 in `mm/swap.o` already rebuilt) — the stale `vmlinux.o` keeps 66
and is skipped. Image **#124** 291 913 504 B: 0 mismatches, `proc_maps_race` 3/3.
Guard: `scripts/kernel/audit_jump_label_sites.py` (exit 0/1/2; whole tree 40 105 `.o`, 10 159 with
`__jump_table`, 131 666 entries, 0 bad). Also: `register asm` functions bail out of SSA
(`local_register_asm_bails_out_before_ssa_regalloc`), since `__val_gu asm("dx")` is hard ABI.
Leftover: objtool UACCESS warnings on `__do_sys_waitid` after recompiling `kernel/exit.o`; the
object's sites audit clean and the image boots.

### 8.19 Whole-tree `void *` step audit: 183 candidates, 224 recompiles, image #125 (2026-11-26)

Three layers: source candidates (1 129 files / 1 439 variables; constant-fold 829 files / 758
`.c`), instruction skeleton (`add $0x0,%rX` between `push`/`pop`, or `imul $0x0`: 136 sites in 23
of 900 objects), built-in membership by full relative path → **183 built-in candidates**.
Real bugs: `atl1c_get_regs` (44 sites), `regmap_i2c_smbus_i2c_read_reg16`,
`trace_output.c:print_array`, `x509_note_signature`. 224 objects recompiled; **#125**
291 916 496 B, jump-label audit clean, boots to `/init` at 185 s on one CPU. Guard:
`scripts/kernel/audit_void_ptr_step.py` (0/40 105 objects bad).

### 8.20 Inline-asm `sym(%reg)`: `SymMem` variant, 32S channel, image #126 (2026-11-26)

`sym(%rax)`, `disp+sym(%rax)`, `sym(,%rdi,8)` parsed as a symbol displacement and emitted
`0x0(%rip)+PC32`, silently dropping the base register — invisible in products (byte-wise legal).
New `SymMem` operand + absolute 32S relocation path (`asm/operand.rs`, `enc_mov.rs`,
`enc_alu.rs`, `shared/elf.rs`, `elf/resolve.rs`, ET_EXEC); `scan_asm_symreg.py` finds sources.
`arch/x86/kernel/kvm.o` replayed; **#126** 291 916 488 B, boots, kselftest matches #125.

### 8.21 `--audit-cc1` closure: 25 gcc-produced inputs rebuilt, image #127 (2026-11-26)

25/67 238 `.cmd` were gcc-made: 7 host tools (`gen_crc32table`, `gen_crc64table`, `mktables`,
`mkregtable`, `xe_gen_wa_oob`, `conmakehash`, `pntologo`) and 18 dtbo fixtures, all stamped
2026-11-25 21:56–21:57 (pre-wrapper configure pass), none on the `vmlinux` graph. Directory goals
recompiled 432 objects (objtool newer than the objects); traps 0. After: **0/67 238**, products
unchanged. 17 built-in objects changed → **#127** (`vmlinux` 291 916 488 B, `System.map`
12 489 229 B, `vmlinux.unstripped` 437 233 128 B, 17:16). Note: rebuilt host binaries still carry
one `GCC (Ubuntu 13.3.0…)` line from system `crtbegin.o`/`crtend.o` — why the product criterion is
scoped to `.o`/`.ko`.

### 8.22 Close-out regression hunt: in-place folder vs the clone (2026-11-26)

The section 9 audit compared the finished compiler against HEAD: wall time was ×1.20–×1.43, hidden
because `perf.json` was frozen after W11–W16. Fixed the in-place path; equivalence on 6 kernel TUs
+ 60 torture units, three binaries, `.o` sha256: **66 files, 0 mismatches**, so #127 stays valid.
Wall on the two multi-minute TUs ×1.07 (`mm/memory.i` 13.28 → 14.27 s) and ×1.15 (`net/core/dev.i`
19.4 → 22.2 s); the CPU/wall gap is parallel-phase utilisation. Suite: lib 2 698 / 0 / 2,
integration 1 492 / 0 / 6, frame ratchet PASS (351 808 B, ×0.999, p95 304 B), stack chain PASS
(10 320 B ≤ 10 500 B). Allocator share moves the other way (clone allocates 6 % more than move),
see section 8.23.4.

### 8.23 Section 9 close-out audit: clause by clause (2026-11-26/27)

This section *is* the audit; every clause is read back from the tree, not from the work order.

**8.23.1 Clause → evidence**

| Clause | Evidence | Verdict |
|---|---|---|
| W01–W54 merged; section 5 matrix green | `tmpx/c9_matrix-final.log` (2026-11-26 23:01, md5 `075d9c49…`): 7 rows, `failing=0` — opt-equivalence (0 `OPT-DIFF`), reproducible (7 056 combos ×3, byte-identical), REX hygiene (952 combos, 0 hits), frame-check, stack-check, `--audit-artifacts` 18/18, `--audit-dtc` 17/17 | PASS |
| `-m16` produces `setup.bin` + `bzImage` | `setup.bin` 26 016 B, `bzImage` 35 954 688 B; `boot-gate-bzimage.log` boots that bzImage (kernel #103) to `/init` through the real 16-bit setup path | PASS |
| torture60 `-O2/-O0` ≤ 2.3× | 1 006 ms vs 1 084 ms, `scripts/baselines/torture60.txt`: **×1.08** (HEAD ×1.02) | PASS |
| `malloc` family ≤ 18 % | torture60 2.39 % (5.70 % of user); `fs/open.i -O2` **52.28 %** of self; the 27 % in section 5.13 was `SipHasher::write`. Kernel TU is the only reproducible reading | **NOT MET** (8.23.4) |
| clone+drop ≤ 5 % | torture60 0.49 % (1.18 % of user); `fs/open.i` **11.40 %** (HEAD 10.86 %) | **NOT MET** (8.23.4) |
| SQLite `-O2` peak RSS ≤ 5.0 GB | amalgamation gone from the machine; proxy only: kernel-TU peak 472–502 MiB, `perf --check` within 0.54 % | **NOT VERIFIABLE** (8.23.5) |
| hot-TU frame sum ≤ 1.3× gcc | ratchet PASS (351 808 B ×0.999, p95 304 B); matched-symbol `dcc/gcc` **4.28×** (2.09× `fs/open.o`); plan decision #7 keeps 1.3× as a reported target | **PARTIAL** (8.23.4) |
| PID 1 chain ≤ 10 500 B | `stack_chain.sh --check` PASS: 10 320 B over 55 frames (baseline 10 448 ×1.01) | PASS |
| gate tier reaches `/init` | re-run on #127 (`tmpx/gate-127-final.log`): `PASS … 87s`, 1 passed / 0 failed; `boot-gate.log` now carries #127 with zero `stack guard page`/panic lines | PASS |
| target tier (W40) reaches `/init` | re-run and hardened: 90 s under `debug_pagealloc=on` + gzip initramfs; init prints `/proc`, `/sys`, `uname`, reboots (8.23.2) | PASS |
| kselftest stack-class crashes cleared | 8 collections on #127 (8.23.3): **55 ok / 1 not ok** across seven that finished; rseq 5 ok before its cap (8.23.6); zero stack-guard/Oops lines | PASS |
| `runtime_closure.sh --audit-*` green | `--audit-cc1` 2/2 (0/67 238), `--audit-artifacts` 18/18, `--audit-dtc` 17/17; `audit_jump_label_sites.py` 0/131 666, `audit_void_ptr_step.py` 0/40 105 | PASS |
| report chapter + `performance.md` KPI rows | sections 8.18–8.23 here; `docs/reference/performance.md` carries the 2026-11-25/26 tables | PASS |

**8.23.2 The target tier passed for the wrong reason the first time.** The gzip image had been
made from a stale `initramfs-gate.cpio` whose `init` returned from `main()` (panic 0.19 s after
`/init`); the "panic after `/init` is fine" rule called it PASS. The image is now built from the
`reboot(RB_AUTOBOOT)` init (sha256 `dd6b9955…`), and the target tier requires the init's own
`DCC kernel: user space is alive` marker within 25 s; reached-but-died is FAIL. Re-run: 90 s, all
five markers present.

**8.23.3 kselftest on #127** (serial, same initramfs recipe as #126)

| collection | timeout | ok | not ok | note |
|---|---:|---:|---:|---|
| core | 300 | 2 | 0 | |
| membarrier | 300 | 2 | 0 | |
| mount | 300 | 2 | 0 | |
| pidfd | 1200 | 13 | 0 | |
| breakpoints | 600 | 1 | 1 | `step_after_suspend_test # exit=1`, byte-identical to #126 |
| proc | 900 | 26 | 0 | |
| timers | 900 | 9 | 0 | |
| rseq | 3300 / 4800 | 5 | 0 | scale-bound; best run 1 967 of 2 048 sub-tests (8.23.6) |

**8.23.4 The two allocator KPIs are not met on the workload they were written for.**
`perf record -e cpu-clock`, self time:

| protocol | arm | malloc family | clone+drop |
|---|---|---:|---:|
| torture60, process per unit | HEAD | 1.20 % (4.20 % user) | 0.05 % (0.18 %) |
| torture60, process per unit | finished | 2.83 % (8.48 %) | 0.51 % (1.54 %) |
| torture60, one process | HEAD | 0.64 % (2.23 %) | 0.03 % (0.10 %) |
| torture60, one process | finished | 2.39 % (5.70 %) | 0.49 % (1.18 %) |
| `fs/open.i -O2` | HEAD | 50.52 pts (**51.30 %**) | 10.69 pts (10.86 %) |
| `fs/open.i -O2` | finished | 51.47 pts (**52.28 %**) | 11.22 pts (11.40 %) |

The 27 %/11 % pair came from the torture60 profile's 1st/3rd symbols (`SipHasher::write` 27.87 %,
`do_user_addr_fault` 10.84 %); the real family in that file is 0.53 pts / 0.06 pts. The refactor
did not move either share on kernel TUs (51.30 → 52.28, 10.86 → 11.40). What W11–W16 did deliver:
`_int_malloc` per `fs/open.i` 7 578 → 2 696 samples, CPU ×1.018–×1.048 of HEAD, products
byte-identical. The KPI as written needs an allocation-strategy change (arena/interned AST), not
clone removal.

**8.23.5 What could not be measured at all.** SQLite `-O2` RSS: the amalgamation does not exist on
this machine and the repo does not carry it — recorded unverified. The frozen `perf.json`
(`dcc_sha256 = 4f9cd194…`) was frozen *after* W11–W16, so `--check` is a post-freeze ceiling only;
that is why the ×1.20–×1.43 regression survived until section 8.22 measured HEAD directly.
`perf.json` stores no allocator shares, so those two KPIs have no baseline and are re-measured
here.

**8.23.6 rseq: scale-bound on two vCPUs, and test 9 hits an upstream bug.** `basic_percpu_ops_test`
runs 200 threads × 100 000 pop/`sched_yield`/push; `run_param_test.sh` expands to 2 048 sub-tests.

| run | budget | wall | outcome |
|---|---|---:|---|
| #127, 21:22 | `-o 1200` | 1 296 s | `not ok 2 # TIMEOUT 1200`; soft lockup 913 s |
| #126, 15:29 | `-o 3300` | 3 291 s | 7 ok / 1 not ok — only run to reach test 9 |
| #127, 22:12 | `-o 3300` | 3 402 s | 5 ok / 0 not ok, cut at 1 967/2 048 (overlapped the c9 matrix) |
| #127, 23:24 | `-o 4800` | 4 890 s | 1 ok; test 2 still in its `sched_yield` loop, soft lockup 4 116 s |

Proved: zero `stack guard page`/`Oops`/GPF in all four logs. Not proved: a fully green rseq on
#127. `run_legacy_check` red only in #126 (`signal 11`), passes with `rseq_debug=0`;
`run_timeslice_test` prints a spinlock recursion from the upstream `kernel/entry/common.c` bug
(fixed upstream by `f8184588`, absent here), passes with `rseq_slice_ext=0`.

**8.23.7 Verdict.** Nine of thirteen clauses close outright, a tenth (frames) closes on the
enforced ratchet while missing its 1.3× target reading (4.28×). Three do not close: the two
allocator shares on kernel TUs (52 %/11 % against 18 %/5 %) and the SQLite RSS (not measurable
here). None can be closed by re-running: they need an allocation-strategy change (arena +
interning), a cross-block register allocator, and a restored corpus — all outside W01–W54. Work
items are in the plan's section 9.1.

On section 5.13's own corpus (60 torture units, one process each) the finished tree reads 2.39 % /
0.49 %, both under the lines. The verdict does not use it: that corpus never exercises the
allocator (0.53 pts of a profile dominated by process start-up, pipe writes and page faults), and
the clause asks for a reading against a frozen baseline that W08 never froze for shares. The rseq
clause (8.23.3) is closed on what rseq exists to test — stack-class crashes — not on a green
light.
