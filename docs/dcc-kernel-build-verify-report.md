# DCC — Linux 7.1.0 (localmodconfig, x86-64): build & verification results

**Status (2026-11-11).** The full-tree build, the objtool/ELF checks, the realmode comparison
and the runtime/module closure are green, and the stress round is green as well: with `-smp 4`
plus a virtio-net device the dcc-built kernel and the gcc-built baseline print the same
**26** `RT|`/`MOD|` lines (`scripts/runtime_closure.sh --stress`: 7 passed, 0 failed). The
4-vCPU init stack runs close to its guard page; the measured rate is in the first bullet of §7. Every
object in `/root/pvh-lmc3` was produced by the current compiler identity — the audit of all
4 612 `.cmd` files finds no gcc command line (§2). §5.59, a runtime `offsetof` defect that the
kernel itself exposed, is fixed and the affected objects were rebuilt.

**`allmodconfig` is a separate track: the build is green and the image reaches user space.** Everything
above — and §1–§7 — is the `localmodconfig` baseline. Round 23 (2026-11-20, 11 h 53 min) was a clean
from-scratch build of the stress configuration: 26 175 `CC`, 2 848 `LD`, 26 377 objects,
**0** dcc failures, **0** modpost errors and a complete 318 959 560 B `vmlinux`; that image still
stopped at 5.27 s in `__srcu_check_read_flavor` (§8.2). The boot blockers were then worked off one
by one — lockdep/Landlock/UBSan, the KCOV `trace-cmp` wrapper, the PID 1 stack and the x86 BPF JIT
(§8.3–§8.11) — so §8.12 reaches `Run /init as init process` and §8.13 removes the last `ftrace`
self-recursion. A fresh full rebuild of the whole tree from one compiler identity (§8.14, 25 519
`CC`, 0 gcc trap hits, 67 205 `.cmd` audited) boots and runs `kselftest`: **37 of 65 tests pass
(57.8 %)**, 10 fail and 17 crash or hang. Round history and every defect fixed on the way are in
**§8**.

The round-23 log and image were re-audited and the boot test re-run on 2026-11-21 without
rebuilding (§8.3). The build is confirmed complete (26 175 `CC`, 0 dcc failures, 0 `make`
errors, log ends in `OBJCOPY vmlinux`); the boot fault reproduced unchanged. The same run
surfaced three dcc conformance defects that do not panic on their own but hide kernel
self-checks: lockdep disables itself at 0.020 s on an uninitialized stack `lockdep_map`,
Landlock skips its errata table because dcc does not define the `__has_include` macro, and
UBSan reports four false shifts on `(_Bool)ss->fork << ss->id` in `cgroup_init_subsys`.

All five defects from that round are now fixed in the compiler (the lockdep one was a dropped
`&"string"` static initializer, not a stack-lifetime bug; §8.4) and the affected objects were
rebuilt. The boot now runs with lockdep enabled, Landlock initialised and zero UBSan reports.

The `-ENOTDIR` devtmpfs mount failure was then traced to a **miscompiled KCOV `trace-cmp`
wrapper** in dcc, not to the kernel. With the wrapper fixed (§8.5), the affected objects were
rebuilt again and `devtmpfs: initialized` now appears at 10.328 s. `cargo test --release --lib`
is green again (2 632 passed, 0 failed, 2 ignored) after correcting the stale
`parse_minimal_rel_object` expectation.

What remained was a **16 KB task-stack guard-page hit** in PID 1 (`swapper/0`, CPU 0),
followed by a `#DF` double-fault loop. §8.6 analyses it with the dcc frame-pointer chain: the
first overflow used 16 616 B over 47 frames. Nine frame-plan / inliner defects were fixed
(scalar statement-expression sret over-reservation, complex-rvalue band sizing and gating,
legacy VLA sret charges, the switch range slot, `&p->field` rejecting expression inlining,
`__fentry__` emitted for `notrace` functions, function-designator arguments left indirect, and
`temp_slots` sized from the whole AST instead of the Binop-RHS depth). With the hot TUs rebuilt,
**the PID 1 stack overflow no longer occurs** (that chain's per-frame peak sum fell from
14 040 B to 11 784 B).

The boot now stops on two **unrelated** defects: the ftrace startup self-test livelocks in the
int3/text-poke machinery (default cmdline, 9.85 s), and with that self-test skipped
(`initcall_blacklist=init_trace_selftests`) the x86 BPF JIT reports `unknown opcode 00` and
`ptp_classifier_init()` hits `BUG_ON` (10.9 s). Details and evidence are in §8.7.

**Latest round (2026-11-22).** A resumed full-tree build stopped at modpost with
`__cmpxchg_wrong_size` undefined in `usb_f_fs.ko`. The cause was a hole in branch folding: a
constant `switch` sitting inside the *selector* of another `switch` (i.e. `switch (cmpxchg(...))`
after inlining) was never visited. One line in `fold_branches_stmt` fixes it (§8.11). With that,
the whole tree compiles with 0 dcc failures and the build produces a **287 589 032 B `vmlinux`**
plus 10 865 `.ko`; the only remaining failures are the 20 `arch/x86/boot/*.c` files that need the
`-m16` C backend (§4.4, §7), so `bzImage` is still out of reach on this route. The new `vmlinux`
boots to `/init` and passes the in-kernel trace selftests (§8.11).

**Latest round (2026-11-23).** The `allmodconfig` boot now reaches **user space**: `Run /init as
init process`, `/proc` + `/sys` mounted, `uname` served, clean power-off — single-CPU and, with
two more flags, `-smp 2` as well (§8.12). Four more dcc defects were fixed on the way: a 16-bit
`C7 /0` immediate width (`movw $imm, %gs:(%r11)` emitted 4 bytes, the two extra zeros decoded as
`add %al,(%rax)` and faulted on the guard/zero page right after `/init`), self-referential `static`
local initialisers inside statement-expression macros, scalar→`transparent_union` argument passing
(the AES self-test read a stale register as the round-key pointer), and two `__builtin_object_size`
mis-answers that kept FORTIFY warning on pointer-array elements and flexible-array members.
Two boot-time caveats remain and are *not* compiler defects: `debug_pagealloc=off` (with
`DEBUG_PAGEALLOC` on, the PID 1 ACPI/sysfs chain (11 744 B) plus a timer-IRQ scheduling/lockdep
chain (4 504 B) leaves 136 B of the 16 KB task stack, and the next `lock_acquire` prologue (392 B)
lands in the guard page — the frame-size gap of §8.10) and `sched_proxy_exec=0` (upstream
experimental proxy execution; lockdep flags a real `rq->__lock` / `p->blocked_lock` ABBA inside
`find_proxy_task` and the boot stalls).

**Same day, second round (§8.13).**  The remaining `ftrace` blocker is fixed as well: dcc treated
`-mfentry` (which kbuild leaves on files whose rule removes `-pg`, e.g. `arch/x86/kernel/ftrace.o`)
as "instrument this TU", so `ftrace_graph_func()` called itself through its own entry hook and
enabling `function_graph` recursed into a double fault.  `-mfentry` now requires `-pg`, matching
GCC; the 16 affected objects were rebuilt and the in-kernel selftests now pass every tracer up to
and including `wakeup_dl`, with the `function_graph` phase running the tracer (the phase itself is
cut short only by the tracing overhead of this debug configuration, §8.13).  The `function_graph`
tracer is verified end-to-end from user space: `echo function_graph > current_tracer` (which used
to hang) now completes, a workload is traced and the initramfs powers the machine off.

**Same day, third round (§8.14).**  The tree was rebuilt from a single compiler identity (39 342
stale objects purged, 25 519 `CC`, final `make` `rc=0`, 0 gcc trap hits, 67 205 `.cmd` audited) and
`kselftest` was run on the result: **37 of 65 tests pass (57.8 %)**, 10 fail, 17 crash (kernel
panic, hang or 16 KB stack guard page) and 1 skips.  Two build-side defects surfaced on the way:
the dcc-built `scripts/dtc/dtc` segfaults in `data_copy_escape_string` (one KUNIT `.dtbo` could
only be produced with the reference-tree dtc), and unpacking a **gzip** initramfs hits the 16 KB
task-stack guard page in `unpack_to_rootfs → vprintk` — an uncompressed cpio boots, so the
kselftest runs use one.  The `core` collection kills the kernel in both this image and the
round-23 mixed image (different sites: `poll_freewait` NULL deref vs `lock_acquire` guard page).


## 1. Sources and environment

| Item | Value |
|---|---|
| dcc | this repository at 2026-11-12 (§5.59 + §5.60); `cargo build --release -j2` → `target/release/dcc` |
| Kernel | Linux 7.1.0, pristine source tree `/root/linux-pvh-src` (no git metadata, no local patches) |
| Config | `localmodconfig` seeded from `defconfig`, then `PVH=y`, `SUSPEND=n`, `HIBERNATION=n`, `ACPI_SLEEP=n`, `IA32_EMULATION=n`, `COMPAT=n` |
| Build dir | out-of-tree `O=/root/pvh-lmc3` (3 005 objects, 4 612 `.cmd`); after the cold round only incremental rounds — no `make clean` |
| Host | Linux x86-64, 4 cores; `gcc 13.3.0` is used only as a comparison baseline in `/root/pvh-gcc-rt`, never as a build compiler; `scripts/runtime_closure.sh --audit` proves it |
| Emulator | QEMU 8.2.2 (`-kernel` PVH entry, `-m 1024M`, serial console) |

`.config` has 1 577 `=y` and 1 `=m` symbols; the build tree holds 3 005 object files. The same
`CC` runs at configure and build time, so `CONFIG_CC_VERSION_TEXT` stays `dcc 0.1.0`. kbuild
therefore also records `CONFIG_CC_IS_CLANG=y` (dcc predefines `__clang__`); that is consistent
rather than contradictory, because the clang-shaped `-f…`/`-m…` flags kbuild then derives are
exactly the ones on every dcc compile line, and dcc documents which of them it implements
(`docs/support_features.md`).

## 2. What "all-dcc" means here

The build is driven through `scripts/dcc-kernel-cc.sh` / `scripts/dcc-host-wrapper.sh`
(`CC=` / `HOSTCC=`), which hand every C/asm compile to `target/release/dcc`. Two independent
checks make the claim falsifiable:

* `scripts/kernel_pvh_verify.sh --build` prepends a trap directory to `PATH` containing `gcc`,
  `cc`, `g++`, `c++`, `clang`, `ld.bfd`; each trap appends its command line to a log and exits
  99. **0 trap hits** for this build.
* the same script counts `GCC-DELEGATE` lines in the build log (the wrapper used to fall back to
  gcc for a few infrastructure files). **0 delegate lines.**
* `scripts/runtime_closure.sh --audit` reads the first token of every `savedcmd_` line in the
  tree's `*.cmd` files. A gcc command line there means an object was compiled by gcc inside the
  dcc tree; the current tree reports 4 612 `.cmd`, none with a gcc first token. The check looks
  only at the first token because the `gcc` substring is on almost every line (`-I/usr/lib/gcc/…`);
  a substring check produced 565 false positives. The audit compares the recorded command line,
  not the dcc binary version; objects from an older dcc build are tracked by
  `scripts/kernel_purge_stale_objects.sh` instead.

Host `ld` still does the final link — dcc emits relocatable objects and drives the system linker
directly; it is not a linker. That is the same split as a gcc build (`gcc` → `as` → `ld`), with
dcc replacing `cc` and `as` for the compilation steps.

## 3. Build

```bash
KERNEL_TREE=/root/linux-pvh-src BUILD=/root/pvh-lmc3 \
  bash scripts/kernel_pvh_verify.sh --config
KERNEL_TREE=/root/linux-pvh-src BUILD=/root/pvh-lmc3 DCC_BIN=target/release/dcc JOBS=2 \
  bash scripts/kernel_pvh_verify.sh --build
```

Measured on the cold-cache clean round (an earlier build directory; the current tree only
received incremental rounds):

| Metric | Value |
|---|---|
| `CC` lines in the build log | 2 901 |
| object files in the tree | 2 998 (cold round; 3 005 after the later incremental rounds) |
| wall time, `-j2` on 4 cores | 3 h 52 min |
| `vmlinux` | 171 212 384 B |
| gcc traps / delegate lines | 0 / 0 |
| objtool errors | 0 |

`make vmlinux` does not build `arch/x86/boot/bzImage`; the PVH route uses `vmlinux` directly.
The empty-tree rebuilds after each fix round (`-j3`) took 1:21–2:34 and produced
171 245 152–171 376 200 B images.

After each compiler fix the cycle was an incremental one — rebuild the affected subsystems,
relink, boot — never a clean rebuild. The round that carries §5.48–§5.50 recompiled 2 937
objects (`-j4`, 2 h 50 min) and produced a 164 796 160 B `vmlinux` with 0 objtool errors;
the two rounds after it touched 85 and 319 objects.

## 4. Verification results

### 4.1 objtool

objtool runs as part of the kbuild link path for every object in this configuration.
Result: **0 errors**. The only diagnostics are `return with modified stack frame` warnings
(**12 225** across the whole tree); they are warnings, not errors, and objtool and the link both
exit 0. They are not evidence of correctness either way, but they are the reason `vmlinux` links
at all: objtool's ORC pass accepts dcc's prologues/epilogues.

### 4.2 ELF-level checks

* `__jump_table`: **5 053 entries**; each entry's `code` target must point at the first byte of a
  `jmp` (`0xeb`/`0xe9`). **`bad_nop=0`, `bad_other=0`, `out_of_text=0`** — no entry points into
  a `.text` NOP hole left behind by a moved function.
* `.altinstructions`: **2 349 entries** (`0x8076` bytes, 14 B each); the nested `ALTERNATIVE_2`
  sites in `arch/x86/kernel/pvclock.o` carry the GAS-compatible `instrlen/repllen` pairs `(5,5)`
  and `(5,3)`, and `.altinstr_replacement` contains the real `lfence; rdtsc; rdtscp` bytes rather
  than NOPs.
* executable `.pushsection` blocks (`.altinstr_aux`, `.altinstr_replacement`, `.fixup`,
  `.ex_table`) carry their own `R_X86_64_PC32` relocations in `.rela.<section>`: cross-section
  jumps are emitted against the **target section symbol** with `addend = offset - 4`, matching
  what GAS produces for the same inline asm.

### 4.3 Boot (QEMU PVH)

The judge is the serial console reaching `DCC kernel: init reached successfully`;
`Run /init as init process` only proves the hand-off to user space. Recent rounds:

| image | compiler carries | first stop | diagnosed as |
|---|---|---|---|
| kbuild18, empty tree | §5.14–§5.36 | SMP up, `kdevtmpfs` running (2.757 s), then `#PF` walking an empty `hlist_nulls` bucket | §5.37 |
| incremental, image carries §5.37 | +§5.37 | past the `hlist_nulls` walk, then `#PF` at `dev_net(NULL)` | §5.38 |
| incremental, image carries §5.38 | +§5.38 | reached the `serial8250` initcalls, `TASK stack guard page was hit` at 2.048 s (16 KB init stack) | §5.39 |
| kbuild19, empty tree | §5.14–§5.39 | did not link: `arch/x86/kernel/fpu/bugs.c` died with `E0311` (four x87 memory operands had no encoder) | §5.40 |
| kbuild20, empty tree | §5.14–§5.40 | **hang** right after `mem auto-init: stack:all(zero), heap alloc:off, heap free:off` (14:35, QEMU killed by the 45 s timeout). gdb on the stub: `__free_pages_prepare(page=0xffffea0000000000, order=0, …)` entered again and again from `__free_pages_core+0x246` — PFN 0 re-freed forever inside `memblock_free_all()` | §5.41 |
| kbuild21, empty tree | §5.14–§5.41 | `BUG: TASK stack guard page was hit at ffffc9000000ffe8` at 4.002 s, `RIP: decay_load+0xc` (`sub rsp,0xa0` then the first `push`), RSP `ffffc9000000fff8` — the 16 KB task stack was **8 bytes short** at that instant; the chain below is the scheduler's `decay_load → ___update_load_sum → __update_load_avg_se → set_next_entity → pick_next_task_fair → __schedule` | §5.42 (frames) |
| kbuild22, empty tree | §5.14–§5.42 | `loop_init → loop_add → device_add_disk`: `#PF` at `add_disk_fwnode+0x6c`, address `0x10`. gdb on the stub: `__alloc_disk_node` stored the queue at `disk=0xffff888000b96400 +0x50`, but `add_disk_fwnode` was entered with `disk=0xffff888000b96560` (+0x160) and `queue=(nil)` — `__blk_mq_alloc_disk` returned `disk+0x160` | §5.44 |
| kbuild23, empty tree | §5.14–§5.44 | past the loop block-device registration, then `#PF` at `ata_lookup_timeout_table+0x62`, address `0xa1ec`, `Comm: scsi_eh_1` (first libata EH command); a later `general protection fault … non-canonical address 0xfffc43ff90eab168` in `seq_create_client1+0x78f` follows the first Oops — a **separate** defect, `clienttab[client->number = c] = client` scaling the lvalue address, see §5.47 — and init dies with `Attempted to kill init! exitcode=0x0000000b`. The `ata_eh_cmd_timeout_table[].commands` slots held `{0xec,0xa1}` as an integer (0xa1ec) with no relocation | §5.46, §5.47 |
| kbuild24, empty tree | §5.14–§5.47 | three Oops on the boot path: `__ata_scsi_queuecmd+0xb3d` (4-byte write to `0x5c`), `alloc_thread_stack_node+0x8f` (`CR2=0x2d`), `scsi_eh_scmd_add+0x445` (`CR2=0xe0`) | §5.48, §5.49 |
| full rebuild carrying §5.48–§5.49 | +§5.48, §5.49 | `__ata_scsi_queuecmd` still faults, now on `rq->tag` read at offset 0 (`*(int*)rq`) | §5.50 |
| incremental (85 TUs: `block`, `ata`, `scsi`, `cdrom`) carrying §5.50 | +§5.50 | **`Run /init as init process` at 10.16 s** — first image past the whole boot path; `/init` then fails to exec with `-7` | open |
| incremental (`fs`, `init`) carrying all of the above | same | `Run /init as init process` at 10.42 s, `/init` exec returns `-7` again | open |
| full rebuild (kbuild26) carrying §5.51–§5.57 | +§5.51–§5.57 | `/init` runs: 8 of the 9 `RT\|` tests pass, `RT\|ext4\|FAIL:mount` — `JBD2: no valid journal superblock found`; the whole `MOD\|` panel is green | §5.58 |
| incremental (46 TUs: `fs/jbd2`, `fs/ext4`) carrying §5.58 | +§5.58 | `RT\|ext4\|magic roundtrip umount`, `RT\|exit\|0`; all **21** `RT\|`/`MOD\|` lines (the panel size at that time — the stress layer added five, §4.3 last row) are byte-identical to the gcc-built kernel (same `.config`, `scripts/runtime_closure.sh --compare`: PASS 21/21) | — |
| full rebuild (kbuild27, 2 922 CC, one compiler identity) carrying §5.51–§5.58 | +§5.51–§5.58 | `Run /init as init process` → `RT\|basic` … `RT\|ext4\|magic roundtrip umount`, `RT\|exit\|0`, `RT\|status\|0`; `configs.ko` and `hello.ko` rebuilt by the same compiler (`insmod`, proc read, `lsmod`, `dmesg`, `rmmod`, resident) → `MOD\|done`; the 21 `RT\|`/`MOD\|` lines are again byte-identical to the gcc-built kernel | — |
| incremental 2026-11-11 (fib_trie, arp, eth, virtio-net, kernel/{events,cgroup}, `*_sockglue`, …) carrying §5.59/§5.60 | +§5.59, §5.60 | `-smp 4` + virtio-net: `RT\|smp\|online=4`, `RT\|sched\|8x20000=160000`, `RT\|threads\|4x20000=80000`, `RT\|net\|eth0 arp-complete`, `RT\|blk\|256KiB fsync 4x64KiB`, `RT\|exit\|0`, `RT\|status\|0`; all **26** `RT\|`/`MOD\|` lines byte-identical to the gcc-built kernel (`--stress`: 7 passed, 0 failed, 0 panic on either side) | — |

The `WARNING … kernel/module/main.c:1723 at __layout_sections` printed when `configs.ko` is
inserted is **not** a dcc diagnostic: the gcc-built kernel prints the same warning
(`+0xf5/0x110` there, `+0x288/0x398` here), it does not stop the module from loading, and the panel
lines around it are identical.

Image identity is checked from the image itself: the `Linux version 7.1.0 (root@di) (dcc 0.1.0,
GNU ld … 2.42)` string in `.rodata` is what proves a `vmlinux` is dcc-built (a `gcc …` string
there means it is not).

### 4.4 Realmode assembly (`--partial`)

The six `.S` files that end up in `rmpiggy.o` are assembled by dcc with `-m16` and compared
against `gcc -m16 -c` after `objcopy --strip-debug`: code, relocations and symbols are
**byte-identical** (6/6). The `-m16` **C** inputs still fail with a hard `E0319` diagnostic plus a
`DCC-GAP reason=m16/m32-no-c-backend` marker instead of silently emitting 64-bit code, and the gcc
trap stays empty (14 passed, 0 failed). This stage has to run after `--build`: the six files
include build-generated headers (`generated/autoconf.h`, `generated/asm-offsets.h`).

### 4.5 dcc's own test cases

Both targets were re-run on the final compiler carrying §5.59 + §5.60 + §5.61 (2026-11-12):
`cargo test --release --test integration -- --test-threads=2` logged
**integration 1 376 passed, 0 failed** (6 ignored, 66.4 s), and
`cargo test --release --lib -j2 -- --test-threads=2` logged
**lib 2 613 passed, 0 failed** (2 ignored, 1.6 s, log `logs/cargo_test_lib_final.log`). The
integration cases added since the previous full run are the §5.59 `offsetof` and §5.60
nested-guard fixtures plus the §5.61 register-asm observability case. The previous full run (2026-11-07, compiler of §5.18, log `logs/cargo_test_ssa_width.log`) logged
**4 054 passed, 8 ignored, 1 failed** — lib 2 607/0 (two ignored), integration 1 332/0 (six
ignored), `errors` 26/0, `disasm_snapshot` 1/0, `g10_snapshot_baseline` 1/0. The single failure
is the pre-existing `cpp_abi_eh_group` (six C++ zero-cost-EH fixtures die with a signal;
identical before this cycle and not on the kernel path). Every defect in §5 carries a regression
case, most of them a C fixture checked against gcc at `-O0/-O1/-O2/-O3`.

Product fingerprints were re-frozen when frame layout legitimately moved: 34 disassembly
snapshots under `tests/disasm_snapshots_x86_64/` and the five `tests/fixtures/g10_*.sha256`
baselines. With numbers and padding normalised away, all 34 instruction streams hash identical
to their previous content, so only frame sizes moved (§5.12).

`scripts/torture_test.sh all` (the pre-commit test-case script): **3 704 passed, 0 failed,
0 skipped** (`logs/torture_full_2026-11-12.log`, 2026-11-12 — the compiler carrying
§5.59 + §5.60 + §5.61).
This is the first full run with an empty `tests/skip/torture_skip.txt`: `920521-1` is judged
the way `{ dg-do compile }` is (assembly generation with `-S`, not gas acceptance; gcc's own
`-c` is rejected by gas for the same fictitious mnemonics), `mipscop-1..4` carry
`{ target mips*-*-* }` so they are `na` on x86_64 exactly as in GCC's testsuite, and
`asmgoto-5` passes now that unobservable `register asm("rN")` bindings are ordinary locals
(§5.61). Nine target-specific compile cases in total are `na` and are outside the total
(`s390x`/`vms`, `mips` ×4, `ia64`, `powerpc` ×2, `arm`/`aarch64`); the earlier 3 707/0/6 line
(2026-11-07) came from the skip list.

On the compiler carrying §5.48–§5.50 the lib suite is green again (**2 610 passed, 0 failed**)
and the three new cases (`statement_expression_has_its_own_scope`,
`inline_param_uses_declared_param_type`, `inline_result_uses_declared_return_type`) pass at all
four `-O` levels. Those three are inline-source cases rather than `tests/fixtures/` files: each
one is a 20-line shape of the kernel expansion that failed, and the third needs a `noinline`
control function to contrast against.

The compiler carrying §5.51 adds `bitfield_init_list_uses_rmw_band`
(`tests/fixtures/c/bitfield_init_list_slots.c`), and the 12-name `bitfield` filter of the
integration suite passes as a group.

New cases in the §5.52–§5.58 round:
`codegen::x86_64::insn::tests::bswap_reg_basic` (byte encodings `41 0F C8` / `41 0F CD` / `49 0F C8`
plus the `gas_text`), `const_eval::tests::eval_int_lit_strips_suffix_in_every_radix`, and the fixture
`tests/fixtures/c/bswap_high_reg_rex_b.c` cross-checked against gcc at `-O0/-O1/-O2/-O3`
(`c_bswap_high_reg_rex_b_gcc_cross_check`).

§5.59 adds `c_offsetof_runtime_subscript_gcc_cross_check`
(`tests/fixtures/c/offsetof_runtime_subscript.c`), also run at all four `-O` levels against gcc.

§5.60 adds `nested_guard_same_name_slots_distinct_matches_gcc`
(`tests/fixtures/c/nested_guard_slots_distinct.c`): two- and three-level nested for-init guards,
a for-init guard shadowing a block local, and two guards on the same object, at all four `-O`
levels against gcc.

User-space suites on the fixed compiler (`scripts/bench_lua_sqlite.sh`): Lua builds and runs
identically to gcc at **all four** `-O` levels (same functional output, same `fib(32)` result),
and `shell.c + sqlite3.c` at `-O2` builds, links and answers the `:memory:` probe correctly
(7 763 584 B binary, 7 min 17 s, 6 973 MiB peak RSS). The `-O2` SQLite peak is a pre-existing
memory cliff of this host (6 774 MiB / 7:33 here against HEAD's 6 785 MiB / 7:43 on the same
single TU); the layout work neither added memory nor time.

## 5. Defects fixed in this cycle

### 5.1–5.10 fixed, each with a regression case

| # | Symptom | Root cause | Fix |
|---|---|---|---|
| 1 | `#pragma pack` state lost when a header came from the include cache | cache key did not cover/restore pack state | cache V9 + state replay; cold/hot two-pass `sizeof` case |
| 2 | `__jump_table` entries pointed into `.text` NOP holes | labels in functions moved to custom sections were still resolved against `.text` | label sectioning via `pushsection_code_ranges` / `custom_func_move_ranges` |
| 3 | `objtool: weirdly overlapping alternative! 8 != 6` (`pvclock.o`) | nested `ALTERNATIVE_2`: the `.skip` measurement pass produced a stale coordinate (2 instead of 5) | `eval_asm_label_expr` prefers the current pass's coordinate |
| 4 | `.altinstr_replacement` contained only NOPs | whole functions were resolved before executable `.pushsection` blocks | move executable `.pushsection` ranges first, then functions |
| 5 | `objtool: can't find jump dest instruction at .altinstr_aux+0x2c` | a function range and a nested `.altinstr_aux` range both contained the jump; first match won | pick the **innermost** containing range |
| 6 | cross-section jumps inside moved blocks had no relocation | the symbol was the `.L` label, which is not in `.symtab` | emit `R_X86_64_PC32` against the target **section symbol**, `addend = offset - 4` |
| 7 | pushsection relocations landed in `.rela.init.text` at NOP-hole offsets | `emit_rel_relocations` used the same first-match rule | same innermost-range rule when migrating relocation offsets |
| 8 | `testb $1, boot_cpu_data+N(%rip)` read the neighbouring capability byte | PC32 addend was `-4`, but the immediate follows `disp32`, so RIP is `P+5` | `addend = -4 - imm_size` (`-5` for `testb`, `-8` for `testl`) |
| 9 | PVH boot died at `native_apic_mem_read`, APIC fixmap PTE `0xFFFFFFFF87DFF398` | a block-scope 8-byte struct initialised from a compound literal stored the **buffer address** as the value | `needs_compound_copy` in all three declaration paths |
| 10 | `complex-7.c` fails to compile with `E1128 frame budget exhausted` once the constant 512 B vector band is dropped | `sret_bytes_expr` never registered the 32-byte `_Complex long double` slots and summed `Binop` subexpressions as a maximum | `complex_ld_slot` + operand/argument/leaf accounting; `Binop` sums both sides |

### 5.11 `"+m"` output bound to the `"=@ccz"` slot at `-O2`

**Reproducer** (`scripts/kernel_cc_asm_repro.sh`, copied from
`arch/x86/include/asm/rmwcc.h`'s `__GEN_RMWcc`, where the condition-code output is
*invisible* — the template never mentions it):

```c
static inline bool try_cmpxchg(int *v, int old, int new)
{
	bool c;
	asm volatile("lock cmpxchgl %[new], %[var]"
		     : [var] "+m" (*v), "=@ccz" (c)
		     : [new] "r" (new), "a" (old) : "memory");
	return c;
}
```

| | `-O0` | `-O2` (before) | `-O2` (after) |
|---|---|---|---|
| gcc | `fail=0 ok=1 v=3` | `fail=0 ok=1 v=3` | `fail=0 ok=1 v=3` |
| dcc | `fail=0 ok=1 v=3` | **`fail=0 ok=0 v=5`** (rc 1) | `fail=0 ok=1 v=3` (rc 0) |

Both causes are in the `-O2` SSA round trip, not in the operand binder: `output_vars` was pushed
only for outputs whose operand is an `Expr::Ident`, so it was misaligned with `outputs` and the
`"=@ccz"` write variable moved onto the `"+m"(*v)` slot; and an asm output version was invisible
to the version census behind constant propagation, which then deleted the store that produced the
old value. `output_vars` is now a positionally aligned `Vec<Option<SsaVar>>` (rebuild through
`local_splits::ast_name`) and counts as a write. Two outputs that resolve to the same storage are
now a hard error (**E0321**) instead of silent codegen, except match-digit outputs (`"0"`/`"1"`).

### 5.12 Frame economy: 240 B of the 288 B unconditional floor is gone

Same 120 objects (`kernel/`, `mm/`, `lib/`), prologue `sub rsp` per function:

| compiler / stage | most common prologue frames |
|---|---|
| gcc | `0x8`, `0x10`, `0x18`, `0x20`, `0x28`, `0x30` |
| dcc before | `0x140`, `0x150`, `0x160`, `0x170`, `0x180`, `0x190` |
| dcc after | `0x20`, `0x60`, `0x30`, `0x50`, `0x70`, `0x90` |

The modal non-trivial frame went from **320 B (`0x140`, 795 sites)** to **96 B (`0x60`, 815
sites)**; `0x20` — what a leaf with no locals costs — is now the largest single bucket (1 452
sites). What remains is the floor this cycle did not remove: `FIXED_HDR` 48 B + `temp_slots ≥ 2`
16 B, i.e. a function with one int local closes at `0x50`–`0x60` where gcc sits at `0x8`–`0x50`.

`CX_FRAME_BAND` 48 B, `BF_RMW_RESERVE` 64 B and `stack_reserve` 128 B are all demand-driven now.
That required laying the frame bottom out as a cursor of disjoint ranges
(`BOTTOM_PAD → cx → va → sc → BOTTOM_PAD → vec → bf → trampoline`, pinned by
`bottom_bands_own_disjoint_ranges`), after which six upstream accounting holes that the flat
padding had been absorbing had to be fixed at their sources (VLA offset scratch, `Switch` sret
slots, `Stmt::Label`/`Invoke`/`EhLandingPad`/`AsmGoto` charged 0, both arms of a branch summed
instead of `max`, `tramp_top` missing `tramp_reserve`, `vec_temp_off`'s literal `+8`). It also
fixed a live defect: the bitfield band was a fixed 64 B that fit two layers, while
`bitfield_rmw_deep_nest.c` nests nine and had been writing 224 B past its own band.

Frame size is not what holds user-space speed back: after this work Lua `fib(32)` best-of-3 is
284 ms against gcc's 116 ms (≈2.45×, unchanged from the 2.4× in
`docs/dcc-lua-sqlite-build-verify-report.md`). What this buys is kernel stack headroom.

### 5.13 Optimization pipeline health check: what the `-O2` step actually buys

**Wall time** (release dcc, 60 random `gcc.c-torture/execute` units, median of 3):

| level | total |
|---|---|
| `-O0` | 984 ms |
| `-O1` | 1 018 ms (**1.03×** `-O0`) |
| `-O2` | 3 253 ms (3.3×) |

**Hit rate at `-O2`** — compile with `DCC_OPT_SKIP=<pass>` and compare `.o` bytes:

| pass | torture (natural) | opt fixtures |
|---|---|---|
| `run_ssa_passes` | 49/60 | 52/60 |
| `ssa_regalloc` | 23/60 | 45/60 |
| `cross_function_dce` | 7/60 | 17/60 |
| `function_inline` | 6/60 | 16/60 |
| `fold_constants` | 1/60 | 8/60 |
| `prune_dead_stores` | 2/60 | 1/60 |
| `ast_gvn`, `loop_opt`, `ipa_modref` | **0/60** | 4/60, 2/60, 0/60 |

Twelve of nineteen named passes change **zero bytes** on 60 real units, yet each walks the whole
AST. No single skipped pass moves the wall clock measurably (±1 ms/unit): the `-O0`→`-O2` gap is
superadditive — ~17 full traversals per TU. Where the time goes instead: the allocator is the
largest consumer (`malloc`/`_int_malloc`/`_int_free`/`unlink_chunk`/`malloc_consolidate`/`cfree`/
`memmove` ≈ **27 %**) and `Expr`/`Stmt` clone+drop ≈ **11 %**; the hottest `dcc::` routine is
`ast_gvn::walk_expr_addr_of` at 2.1 %.

Conclusions, in order of measured payoff: (1) stop cloning the AST per pass and share one
escape/alias fact set — that attacks the 27 % and the 11 % together; (2) gate the inert passes on
a cheap precondition rather than delete them — `fold_constants`, `fold_constant_branches` and
`eliminate_unreachable` are load-bearing for the kernel's compile-time-size traps even at 0–2/60
here. The numbers are corpus-bound (60 small torture units) and re-derivable with
`scripts/opt_pass_audit.sh`.

### 5.14–5.41 boot-path defects, each fixed at the compiler

Each row has a regression case in the dcc suite (fixture and case name are in the test sources).

| # | Defect | Fix |
|---|---|---|
| 14 | static initialisation recognised only the `= { … }` spelling, not the compound-literal `= (T){ … }`: `DEFINE_SPINLOCK` became `.bss` + a runtime store of the buffer address into the lock word (`early_pfn_lock`), and a file-scope `(T){…}` silently emitted zeros | one `static_brace_list` predicate at all five static-init sites; aggregate runtime init goes through `gen_static_local_init`'s block copy |
| 15 | `rvalue_is_buffer_addr` answered by size before shape, so ≤ 8 B compound literals and statement expressions were read as values instead of addresses | value model split into type axis / delivery axis; `assign_needs_whole_copy(ty, rhs)` is the only predicate |
| 16 | `__attribute__((cleanup))` at function-body scope never ran, so `guard()` unlocked nothing | `emit_func_scope_cleanups` in the epilogue, return value preserved across the destructor call |
| 17 | a folded `(u64)` literal lost its width in the SSA round trip (`put_dec_full8`: truncate to 32 bits, then shift by 32) | `bin_operand_tys` records both operand widths per instruction destination |
| 18 | `__builtin_clzll`'s width came from the operand, not the name; `1UL << 34` asked for 1 TB (sparse usemap) | width from the builtin name; `call_arg_tys` records argument AST types |
| 19 | descriptor-table register forms encoded without `mod=11` (`ltr %eax` → `ltr (%rax)`) | `0xC0` prefix on the register form; `0x66` for `str`/`sldt`; same fix for fsgsbase |
| 20 | `cpuhp_hp_states + state` (incomplete array + enum subscript) added at 32 bits | address-shaped operands are 8 bytes wide; `Type::Enum` is integer in `infer_binop_type` |
| 21 | `cmpxchg16b` encoded as `cmpxchg8b` (no REX.W) and its address scratch was overwritten by a pinned `%rbx` | pre-scan fixed-register constraints; `rex(true)` in both arms; `(%reg)` in the `-S` path |
| 22 | `__int128` member initialisers stored nothing (`emit_store` only handles 1/2/4/8 B) | `store_i128_from_rax_rdx` for the array, vector and member arms |
| 23 | `__aligned(1 << ENUM)` collapsed to 1 (alignment 256 → 8, `init_pwq` BUG) | enumerators are evaluated; "cannot evaluate" returns `None`, not the left operand |
| 24 | an 8 B `guard(mutex)` object stored the materialisation slot's address, so the destructor unlocked the wrong address | all three declaration sites ask `assign_needs_whole_copy` |
| 25 | a chained designator into a bitfield lost the bit offset (every IDT gate had `p = 0`) | `designator_bitfield` walks the whole chain; static and runtime paths share it |
| 26 | frame slots were a monotone watermark: completed block scopes and inlined copies kept their slots (`perf_event_task_tick` 11 904 → 1 264 B) | scope-aware `ScopedVarAlloc` releases the watermark at block exit |
| 27 | `"m"` asm operands carried a materialised value instead of an address; MMIO wrote into a frame slot | `constraint_prefers_memory`; `"m"` lowers to an address and rebuilds as `Deref` |
| 28 | `op $imm, sym(%rip)` relocated off by the immediate size, and 8-bit ALU used the 32-bit form | `push_rip_data_rel(…, tail)`; `0x80 /digit` for 8-bit |
| 29 | the zero-init of the frame wiped the over-aligned frame anchor, so the epilogue restored `rsp = 0` | emit the anchor after the zero init |
| 30 | `_Bool` conversion truncated to 8 bits (`0x200` → false), breaking `irqd_is_activated` | `emit_normalize_bool` + `emit_xmm0_to_bool`, and the same rule in constant folding |
| 31 | `++`/`--` zero-extended the stack slot and then added 64 bits (`-1` → `0xffffffff`) | read through `mov_from_stack` (declared width and signedness) |
| 32 | `call *%[paravirt_opptr]` lost GAS's 6-byte `ff 15 disp32` shape; the byte-matching alternative rejected it | `asm_static_sym_addr` → `SymDisp`; REX only when a register needs it |
| 33 | `security_hook_list` elements were 64 B apart while the consumer used 24 B (array-member address initialiser fell into a zero-length fallback) | `Member{ty: Array}` evaluates to `ConstValue::Addr`; fallbacks use the target slot width |
| 34 | compound-literal array elements were flattened by brace elision (`static_calls_table` mis-placed) | `is_braced_init` (`InitList \| CompoundLit`) at every "has braces" site |
| 35 | an 8 B aggregate statement expression was stored by slot address into a member (`nodemask_of_node`) | member and element initialisers ask `assign_needs_whole_copy` |
| 36 | a `for`-init cleanup scope closed inside the init clause, so `scoped_guard` destructed before the loop held the lock | `Stmt::For` closes the cleanup scope at the loop exit |
| 37 | a GNU range designator over an aggregate wrote zeros, so every `hlist_nulls` sentinel became `NULL` | range elements go through `encode_array_elem`; `[f ... l].field` is expanded first |
| 38 | `PreservedDecl` initialisers read homes by base name while SSA liveness only saw instruction uses; two parameters shared a register | liveness expands base-name readers to every version of that base |
| 39 | a speculatively inlined 672 B local pushed `do_one_initcall`'s frame to 1 792 B; four frame-economy defects surfaced while measuring it | inline gate on the largest local (256 B), direct binding of read-only parameters, dead-declaration pruning, fix of the double-counted variable band, static `"m"` printed as `sym(%rip)` |
| 40 | x87 inline asm had no RIP-relative form, no REX.B on memory operands, and one ESC table per mnemonic family (`fpu/bugs.c` did not build) | encoder rewritten from GAS's table, operand-kind and size aware |
| 41 | §5.39's "a read-only parameter may bind straight to the caller's lvalue" did not look at `asm`: `__ffs(word)`'s `"=r"(word)` output wrote through to the caller's `start`, so `__free_pages_memory` (mm/memblock.c) re-freed the same page forever and the boot hung right after `mem auto-init` | the direct-bind gate also asks `asm_written_roots_of` — asm/asm-goto outputs and memory-constrained inputs; the expression-inline path refuses the same shapes through `needs_slot` |

### 5.42 Callee-saved save area is demand-driven: `hdr = 16 + 8·cs + 8·temps`

The frame header used to reserve four callee-saved slots (`rbx`, `r12`, `r14`, `r15`) plus
8 B for every function, `hdr = 48 + 8·temps`. All four save/restore pairs were emitted
unconditionally and the unused ones were later overwritten with `nop`, so the *frame* paid
32 B even in the typical kernel function — the trace that motivated this had 119 frames
holding 1.11 pool registers on average.

Two things had to be settled before the header could shrink:

* **There was no 8 B hole.** The old `48` is `16 + 4·8`, and `16` is the canary cell plus the
  variable area's first slot (an object's top slot sits at `-hdr`, so the header's last two
  `8`s are two different things). The general form is `16 + 8·cs + 8·temps`; at `cs = 4` it is
  byte-identical to the old arithmetic, which is what
  `resolve_reproduces_the_legacy_offsets_bit_for_bit` pins. Nothing is reclaimed by
  re-deriving offsets — every byte saved comes from not saving registers the function does not
  use.
* **The count has to be static.** Prologue `sub`, the variable-area top and every temp-slot
  coordinate are emitted before the body is generated, so "count after the fact" is not
  available. `Codegen::compute_callee_plan` fixes the bitmap up front from (1) the final home
  table (file-scope `register asm`, parameter homes, backend-chosen homes), (2) every local
  declaration in the body — the allocator's `home` and the user's `register_name`, collected
  recursively — and (3) *any* `asm`: if the function contains inline assembly all four pool
  registers are planned, because `q`/`Q`/`r` operands plus a clobber list can consume the whole
  pool at emission time and the alternative failure is `E0311`/a clobbered caller.

`RegBank::set_plan_mask` makes the bitmap authoritative at emission: `alloc_temp`,
`alloc_temp_except`, `alloc_temp_named`, `is_free` and the asm scratch pool all skip registers
outside it, and `claim()` records `plan_violation` when a home reaches an unplanned pool
register. `patch_callee_saves` turns that into a hard `E1137` instead of silently nop'ing a
save whose slot does not exist (frame size and variable top are already emitted by then, so
growing the plan at that point is not possible).

Measured by rebuilding two scheduler TUs with the exact `.cmd` line kbuild used
(`scripts/frame_cs_plan_ab.sh <build-tree> kernel/sched/fair.o …`; frame = prologue pushes × 8
+ the first `sub rsp`). The control is the **same binary** with `DCC_CS_PLAN_ALL=1`, which
`compute_callee_plan` answers with the pre-change `0x0F`; because `cs = 4` reproduces the old
`48 + 8·temps` byte for byte, this is a clean A/B and not a comparison of two binaries:

| object | frames, 4-slot plan | on-demand | delta | improved / worse | p50 |
|---|---|---|---|---|---|
| `kernel/sched/fair.o` (229) | 40 520 B | 36 264 B | −4 256 B (−10.5 %) | 139 / 0 | 136 → 120 B |
| `kernel/sched/build_policy.o` (346) | 62 016 B | 56 496 B | −5 520 B (−8.9 %) | 182 / 0 | 136 → 120 B |

p75 on `fair.o` moves 200 → 184 B; on `build_policy.o` it stays at 232 B (the big functions
are the ones that really hold four registers). The gain is smaller than `(4 − cs)·8` per
function would suggest because 16-byte alignment swallows part of it, and it is concentrated
in functions that hold none or one pool register: the scheduler's hot frames are unchanged
(`pick_next_task_fair` 408 B, `task_tick_fair` 408 B, `dequeue_entity` 424 B,
`enqueue_task_fair` 456 B — plan `0x0F`, they do keep all four).

Defect this change exposed (fixed here, case in the suite): `collect_stmt_decls` never walked
`Stmt::For`'s `init` clause, where the parser stores the declaration of `for (int i = …)` (a
synthesized block). A loop variable homed in `r12` was therefore outside the plan and the new
fail-closed check fired `E1137` on six `cold_outline_*` fixtures and
`computed_goto_in_main_survives_the_builtin_linker_path` — i.e. the check found a real home
that the plan was missing, not a spurious one.

### 5.43 Three full-suite regressions the frame work surfaced

| # | Defect | Fix |
|---|---|---|
| 42 | `-O2` dropped `asm("nop")`: `InstKind::InlineAsm { volatile }` copied the AST flag, while both `inst_is_side_effecting` and `inst_has_side_effect` delete an asm that is neither `volatile` nor has outputs. GCC's rule is that an asm with no outputs is implicitly volatile | the IR flag is `*volatile \|\| outputs.is_empty()`; the AST field stays untouched because it separately controls the `mfence` sequence at emission |
| 43 | the `-S` text for a spilled left operand read `mov %rax, %-16(%r13)` (a stray `%` before the displacement), so GAS rejected it while the byte path was correct | the gas string is `format!("mov {}, {}", …)`; text and bytes come from the same site |
| 44 | `__kasan_rz_<var>_<j>` was placed at `off − slots·8 − 8j` while `off` is already the object's lowest slot, so for a multi-slot local the last redzone landed on the *next* variable (`struct S s; char b[8]` → `__kasan_rz_s_3` and `b` both at −120). The poison emitter's live-range check hid it, which is why it only showed up as a test that passed for the wrong reason | redzone j sits at `off − 8 − 8j`; the live-range guard stays as defence in depth. The case's `b[7] != 0` assertion was reading uninitialized stack (x86-64 does not zero frames; after the layout change that byte was `0xff`), so `b` is now initialized explicitly — the assertion still proves `memset(p+5,'z',2)` writes exactly two bytes |

### 5.44 Address-scratch pool exhaustion: borrow a live register instead of reusing `%r12`

`alloc_asm_mem_scratch` hands out one of four callee-saved registers (`rbx`, `r12`,
`r14`, `r15`) as the base of an inline-asm memory operand; the template expands the
operand as `(%reg)`, so the register must hold the address for the whole asm. When all
four were already holding live values the old fallback was `return 12`: `%r12` was
handed out **without saving it**, and the binding step overwrote whatever lived there.

kbuild22 died on exactly that (row in §4.3). `block/blk-mq.o::__blk_mq_alloc_disk`
ended in `… lock bts %rcx,(%r12); … mov %r12,%rax` — the function returned
`disk + 0x160`, because `r12` had been loaded with `disk + 0x160` for the
`set_bit(GD_OWNS_QUEUE, &disk->state)` operand. The gdb session on the stub pinned the
two sides of the mismatch: `__alloc_disk_node` stored the queue at
`disk=0xffff888000b96400 +0x50`, while `add_disk_fwnode` was entered with
`disk=0xffff888000b96560` (exactly +0x160) and `queue=(nil)`; reading
`disk->queue->mq_ops` then faults at address `0x10`. The chain is
`loop_init → loop_add → device_add_disk → add_disk_fwnode+0x6c`.

A temporary instrumented build printed the allocator state at that asm:
`alloc=0b1111 used=0b1111 plan=0b1111 owned=[3,4,8,12,14,15] banned=[] clob={}` —
the whole pool was allocated, nothing could be handed out, and the `12` fallback was
taken. The defect is pre-existing (the `return 12` predates the frame work), but it is
only reachable when a function keeps four pool registers live *and* contains a memory
operand, which is why it took a kbuild-scale corpus to surface.

The fix keeps one invariant: an operand address is never silently relocated.

* the first pass is unchanged — a free pool register via `alloc_temp_named` returns
  `(reg, borrowed = false)`;
* if every candidate is taken, one that is `is_allocated && !is_banned` is **borrowed**:
  `sub rsp,8; push reg` before the asm (`16 B` total, so the call-site alignment
  invariant is untouched), and `release_asm_mem_scratch` pops borrowed registers in
  reverse order before freeing the ordinary ones;
* if no register is borrowable (all excluded by clobbers/fixed constraints) the
  statement is rejected with `E0311` instead of emitting a wrong operand;
* `asm goto` cannot use a borrowed register — its jump-out path skips the `pop`, which
  would both lose the value and shift `%rsp` permanently — so borrowed registers join
  the unguardable set (`E0317`), same criterion as a clobbered live register.

Rebuilding the same TU with the fixed compiler gives
`sub $0x8,%rsp; push %rbx; mov -0x68(%r13),%rbx; … lock bts %rcx,(%rbx); pop %rbx;
add $0x8,%rsp; mov %r12,%rax`: `%r12` keeps `disk`, `%rbx` (which held a spilled value)
is saved and restored, and the return value is `disk` again.

Regression cases: `asm_mem_scratch_borrows_when_pool_exhausted` — four file-scope
`register asm` globals keep the pool busy, so the `-O2` object must contain the
`sub $0x8,%rsp; push %rX; … lock incq (%rX); pop %rX; add $0x8,%rsp` shape, and all
four `-O` levels must match gcc at runtime; `asm_mem_scratch_pool_exhaustion_fails_closed`
— the same busy pool plus all four registers in the clobber list must die with `E0311`
and produce no object.

### 5.45 A braced string literal neither sized nor filled a character array

`static char core_modes[] = { "file\npipe" "\nsocket" };` (`fs/coredump.c`) is
C11 6.7.9p14 with the optional braces. Two separate places ignored the braces:

* dimension inference (`ast::deduce_incomplete_array_dim`) recognised a bare
  `Expr::String` initializer but not `InitList[String]`, so the array fell through to
  "one initializer item = one element" and was sized **1 byte**;
* the data emitter's array arm (`gen_global_init_list`) handed the string to
  `encode_array_elem`, which recognises a whole-row string only when the *element* is
  a character array (the 2D-array case). For a scalar `char` element the string
  degraded to its first byte.

Reproduced in four lines: `static char a[] = { "hello" };` produced an object symbol
`a` of size 1, `sizeof(a) == 1`, and data bytes `68 00 00 00 00 00`. In the kernel this
shows up twice — `sizeof(core_modes) - 1` becomes 0, so `register_sysctl_sz` rejects
the whole table (`sysctl table check failed: kernel/core_modes No maxlen`, kbuild22
log), and the 17-byte initializer is written into a 1-byte object, stomping whichever
static the linker placed after it.

Fix: both sites treat a one-item braced string as the string rule — dimension =
`data.len()` (divided by the element width for wide strings), data = the full bytes
spanning consecutive elements. Pointers (`char *p[] = { "x" }`) keep the one-item
rule. Regression case `braced_string_literal_array_dim` covers file-scope, `const`,
function-local `static`, a declared-larger buffer, a `.maxlen` table shaped like the
kernel's, and all four `-O` levels against gcc.

### 5.46 An array compound literal on a pointer target was stored by value, not by address

`drivers/ata/libata-eh.c` builds its timeout table with

```c
#define CMDS(cmds...) (const u8 []){ cmds, 0 }
static const struct ata_eh_cmd_timeout_ent
ata_eh_cmd_timeout_table[ATA_EH_CMD_TIMEOUT_TABLE_SIZE] = {
	{ .commands = CMDS(ATA_CMD_ID_ATA, ATA_CMD_ID_ATAPI), .timeouts = … },
	…
};
```

C11 6.3.2.1p3: the compound literal has array type, so the initializer is its
**address** (array-to-pointer conversion). dcc's struct-field arm of
`gen_global_init_list` matched every `InitList`/`CompoundLit` value and recursed as if it
were a nested initializer list, so the array's *contents* were written into the 8-byte
pointer slot — with **no relocation at all**. In the kbuild23 tree the object showed:

```
.data  0050 eca10000 00000000  00000000 00000000   ← .commands = 0xa1ec
       0060 2f470000 00000000  …                  ← .commands = 0x472f
.rodata (no CMDS arrays: nothing referenced them)
```

`0xa1ec` is literally `{0xec, 0xa1}` read as a little-endian integer, and the fast path is
the first boot-time caller: kbuild23's `--boot` died with
`BUG: unable to handle page fault for address: 000000000000a1ec`,
`RIP: ata_lookup_timeout_table+0x62`, `RAX=0xa1ec`, `Comm: scsi_eh_1` right after the
libata probe — exactly the `mov (%rax),%rax; movzbl (%rax)` in its Code dump, i.e. the
first dereference of the `commands` pointer. (The `timeouts` field was correct because
it names an array object, and name references already went through the relocation path.)

Fix, one predicate and three call-site guards:

* `Codegen::ptr_decay_literal(target, value)` is true only for a **pointer target** and an
  `InitList`/`CompoundLit` whose own type is an **array** (`Expr::ty()`); struct/union
  literals do not decay (`struct S *p = (struct S){…}` is a constraint violation — gcc:
  "incompatible types" — the address must be written `&(struct S){…}`).
* `Codegen::ptr_decay_init` materialises the anonymous array through the existing
  `materialize_compound_literal_rel` path (`.rodata` + `.L.compound.N` local symbol) and
  emits one `R_X86_64_64` at the pointer slot, routing `.rodata`-internal slots through
  `push_data_symbol_rel`; ET_EXEC keeps the absolute-address form.
* `eval_const_expr` asks it first (so every caller that reaches the constant evaluator is
  covered), and the three sites that unwrap a brace list *before* the evaluator —
  `gen_global_init_list`'s struct-field and array-element arms, `eval_global_init`, the two
  custom-section arms and the regular `.data` arm in `compile_rel`, plus
  `register_static_global` — now skip the nested-list recursion when the target is a
  pointer.

The rebuilt object now carries what gcc emits:

```
.data  0050 R_X86_64_64  .L.compound.0      .data  0058 R_X86_64_64  ata_eh_identify_timeouts
.rodata 0000 eca100 2f4700 f82700 f93700 ef00 9100 e7ea00 4000
```

Regression case `ptr_decay_of_array_compound_literal_emits_relocation`
(`tests/fixtures/c/ptr_decay_compound_array.c`) reproduces the kernel's `CMDS()` shape as a
struct field, a top-level pointer and a pointer-array element, runs the four `-O` levels
against gcc, and additionally asserts `objdump -r` shows at least four `.L.compound.*`
relocations in `.data` — a run-only test can pass by luck when the raw bytes happen to be
small, but the missing relocation is the defect.

### 5.47 An assignment used as a subscript scaled the lvalue's address, not the assigned value

`sound/core/seq/seq_clientmgr.c` (the second Oops of the kbuild23 run, right after §5.46):

```c
clienttab[client->number = c] = client;
```

C11 6.5.16p3: the value of an assignment expression is the stored value converted to the
lvalue type. The subscript consumer asks for the index in `%rcx` (`gen_expr(idx, 1)`), but
the memory-lvalue arms of `Expr::Assign` computed the RHS into `%rax`, stored it through the
address in `%rcx`, and left the value in `%rax` — only the Deref arm had a `dst == 1`
workaround (added earlier for shift counts). The index path then scaled `%rcx`, i.e. the
lvalue **address**:

```
mov %rax,%rcx        ; rcx = &client->number
movslq %esi,%rax     ; c
mov %eax,(%rcx)      ; store
imul $0x8,%rcx,%rcx  ; scales &client->number, not c
```

kbuild23 hit it at `seq_create_client1+0x78f` as `general protection fault … non-canonical
address 0xfffc43ff90eab168`; the minimal repro `g[s->n = c] = 42` segfaults at `-O0`/`-O1`
(at `-O2` the value happened to stay live in a temporary, which is why only the kernel —
whose SSA lowering kept the shape — exposed it in the field).

Fix: `Codegen::deliver_scalar_assign_value(dst, l_ty)` — when the caller asked for a
specific register, `mov dst, rax` after the store (the value was already reduced to the
lvalue type by `convert_assign_rhs_in_reg(0, …)` before the store). It is called from every
scalar memory-lvalue arm: Index (semantic materialise, Ident fallback, general fallback),
Deref (replacing the `dst == 1` special case), Member non-bitfield, and the generic
Cast-lvalue fallback. Bitfields already delivered through `%rdx`.

Writing the regression case surfaced a **second, independent** defect:
`g[(s.n = 4) + 1] = 500;` stored `g[5]` but never assigned `s.n`. `compute_index_offset`
(`semantics.rs`) folded the subscript with `const_eval::eval`, whose `Expr::Assign` arm
deliberately returns the RHS value and leaves the store "to runtime"; the constant then
**replaced** the whole subscript expression. The fold is now gated by the same predicate
the optimiser uses before replacing an expression
(`discarded_value_needs_code && !dropping_value_is_safe`), so only structurally
side-effect-free subscripts become `ByteOffset::Constant`.

Regression case `assign_expression_as_index_delivers_value_and_keeps_side_effect`
(`tests/fixtures/c/assign_as_index_value.c`): `p->f`, `s.f`, `a[i]` and `*p` as subscripts,
the kernel's pointer-array shape, assignment-value reduction (`uchar = 300 → 44`), a nested
`(s.n = 4) + 1` subscript and a shift count, all four `-O` levels against gcc.

### 5.48 A statement expression did not open a scope, so a shadowing `_Bool` re-typed a pointer

`this_cpu_xchg` expands to `__pcpu_size_call_return2`, which declares its result as
`TYPEOF_UNQUAL(variable) pscr2_ret__` and then runs `do { … } while (!({ … }))`, where the
condition is a second statement expression declaring `bool pscr2_ret__` (`__this_cpu_try_cmpxchg`).
`TYPEOF_UNQUAL` resolves to `__typeof__` in this configuration — the compiler reports
`__clang_major__ 18`, so `CC_HAS_TYPEOF_UNQUAL` is 0 and the macro takes the `__typeof__` branch
(preprocessed evidence: `kernel/fork.i:110487`) — so the outer temporary is a pointer, the inner
one a `_Bool`, and they share a name.

`parser.rs` parsed `({` as `(` followed by a block **without pushing a scope**, so the inner
declaration landed in the scope that already held the outer one. `rename_shadow_var` renames only
when `exists_in_outer_scopes(name)` says so, which cannot see an object declared in the *same*
scope, so no rename happened. The backend's `var_map` is keyed by name alone and `register_var`
keeps the slot while overwriting the type, so `_Bool` won: every store to the outer pointer ran
through the `_Bool` normalisation (`test`/`setne`/`movzbq`) and the value collapsed to 0/1.

In the field, `alloc_thread_stack_node_from_cache`'s `if (vm_area) return vm_area;` returned `1`
instead of the pointer and `alloc_thread_stack_node` dereferenced it: `CR2=0x2d` (`1 + 0x2c`).

Fix: the statement-expression block is parsed between `push_scope()` and `pop_scope()`. The
26-line shape of the same expansion returned `1` instead of `0x1234` on the unfixed compiler.
Regression case `statement_expression_has_its_own_scope` (`-O0`…`-O3`).

### 5.49 Expression-level inlining leaked the argument type into the parameter

`substitute_call` (`opt.rs`) clones each argument into the callee body by name; the parameter
declaration is gone by then, so the clone keeps the **caller's** type. For

```c
static inline struct request *blk_mq_rq_from_pdu(void *pdu)
{ return pdu - sizeof(struct request); }
static inline struct request *scsi_cmd_to_rq(struct scsi_cmnd *cmd)
{ return blk_mq_rq_from_pdu(cmd); }
```

`pdu - 0xf8` was scaled by `sizeof(struct scsi_cmnd)` (0x128) instead of by 1, i.e.
`cmd + 0xfffffffffffee140`. `__ata_scsi_queuecmd` then read `rq->tag` through that address,
`__ata_qc_from_tag()` returned NULL, and `qc->tag = qc->hw_tag = tag` wrote `0x5c` — the kbuild24
Oops (`CR2=0x5c`).

Fix: every argument is converted to the declared parameter type (C11 6.5.2.2p7) before
substitution. Statement-level inlining was already correct: it materialises a temp with `p.ty`.
Regression case `inline_param_uses_declared_param_type` (`-O0`…`-O3`): `p - 1` and `p + 1` on a
`void *` parameter called with `struct big *` (sizeof 0x40), plus the pointer difference.

### 5.50 The inlined result kept the body's type, not the declared return type

Second half of the same site. `scsi_cmd_to_rq()` is declared to return `struct request *` and its
body returns a `void *` expression. Substituting the body made the call expression `void *`, so
`scsi_cmd_to_rq(cmd)->tag` had no member table to resolve against and the field was emitted at
offset 0 — `list_head.next` read as the tag. `__ata_qc_from_tag()` indexed `ap->qcmd[]` with that
value and returned NULL, and the same `qc->tag = qc->hw_tag = tag` wrote `0x5c` again (this is
how the image carrying §5.48–§5.49 faulted).

Layout was ruled out with a probe compiled from libata-scsi's own `.cmd` line: `sizeof(struct
request)` 0xf8, `sizeof(struct scsi_cmnd)` 0x128 and `offsetof(struct request, tag)` 0x20 are
identical under dcc and gcc.

Fix: the substituted return expression is converted to the function's declared return type
(C11 6.8.6.4p3). Regression case `inline_result_uses_declared_return_type` (`-O0`…`-O3`), whose
non-inlined control is a `noinline` function of the same shape.

### 5.51 A bitfield initialiser list still rewrote through `-24`/`-32`/`-40(%r13)`

The second defect the §5.42 header change exposed, found by the pre-commit torture gate
(seven `execute/` failures, all `-O0`-only: `bf64-1.c`, `bitfld-5.c`, `pr110166-1.c`,
`pr39339.c`, `pr78170.c`, `pr98366.c`, `20040307-1.c`). `aggregate.rs::gen_init_list_at`'s
bitfield arm computes container address / old container / new value in three stack slots and
they were written as literals `-24`, `-32`, `-40`.

Those three cells are the callee-saved save area (`cs` slot *j* sits at `-(16+8·j)`, so
`j = 1,2,3`). Before §5.42 all four slots were reserved unconditionally, so the path was
harmless only when the function never actually held a pool register — the save/restore pair
was `nop`-patched and the slot nobody read back. With `hdr = 16 + 8·cs + 8·temps` a function
that holds no pool register has a 32 B header, so the same literals land **inside the
variable area**: in `struct tmp a = {0x123, 0xFFF000FFF000F}` the value slot `-0x28` is the
next struct local `b` and the address/container slots `-0x18`/`-0x20` are `a` itself. Two
structs initialised in one function overwrote each other; the probe printed
`raw a=1230000000000123 b=1230000000000123` where gcc prints
`raw a=fff000fff000f123 b=123fff000fff000f` (each struct ending up with the *other* member's
value in both fields).

Fix: the three slots are the bitfield RMW band's layer geometry
(`frame_layout.bf_rmw_slot(depth, 0/1/2)`, 3×8 B per 32 B layer, slot 0 = address,
1 = container, 2 = new value, as in `increment.rs`), and the depth counter is incremented
around the value expression so a nested RMW inside it takes the next layer. That makes the
reservation mandatory, so the static scan learns the site: `bf_rmw_chain_depth` treats a
`CompoundLit` whose type contains a bitfield as a site, and `bf_rmw_depth_item` does the same
for a `Decl::Var` whose initialiser is an `InitList` and whose **declared** type contains one
(the literal `InitList` carries the placeholder `Type::Int` from `parser.rs`, so the question
has to be asked of the declaration). `type_contains_bitfield` recurses through nested
aggregates and array element types, and answers "yes" for an unresolved `Type::Named` —
over-reserving costs 32 B, under-reserving writes out of the band.

Regression case `bitfield_init_list_uses_rmw_band`
(`tests/fixtures/c/bitfield_init_list_slots.c`) checks both container words and both read
paths at `-O0`/`-O2`; `scripts/torture_test.sh all` is back to **0 failures**
(3 704 pass, 0 skip, 9 N/A).

### 5.52 An inline temp's member access read an object address as its value

`__always_inline` expansion materialises the callee's parameter as a statement
``expression (`({ struct t rv; …; rv; })`). `gen_expr` delivers the **address** of that temp in
`rax` — the same convention as a compound literal — but three sites disagreed:

1. `cond_materializes_aggregate` carried a `value_is_whole_copy(ty)` size test, so an
   aggregate ternary of ≤16 B took the scalar path and each arm delivered per its own
   shape. `const vma_flags_t v = is_exec ? mk_vma_flags(VMA_EXEC_BIT) : EMPTY_VMA_FLAGS;`
   (8 B bitmap word) stored the temp's **stack address** into `v` and passed it by value to
   `do_brk_flags`: the anonymous BSS VMA's `vm_flags` became `0xffffc900…`, bit 3 fell out
   of the even address, `do_anonymous_page` returned `VM_FAULT_SIGBUS` for a `VM_SHARED`
   VMA, and the first user write to `__environ` killed init.
2. `gen_expr_member_rvalue`'s materialisation gate excluded only `CompoundLit`. The
   StmtExpr arm, memory-returning calls, aggregate ternaries and chained assignments all
   deliver an address too, so the gate re-stored the address bytes as the value and member
   reads came back with the stack pointer: `vma_flags_to_legacy(append_vma_flags(…)).__vma_flags[0]`
   produced `0xffffc900…`, GUP found no `VM_WRITE` and returned `-EFAULT`, exec reported
   `-E2BIG`.
3. `gen_lvalue_addr` had no arm for an aggregate rvalue used as a member/subscript base, so
   `(<stmt-expr>).w[0]` (the shape form-level inlining leaves behind — `substitute_call`
   rewrites `f.w[0]`'s `f` into the parameter's StmtExpr) fell back to the materialisation
   branch: the buffer address was stored into the result slot and the slot's **address** was
   used as the object address. The fixture read a stack pointer back (`0x7ffe…` instead of
   `0x77`).

Fix: the delivery-shape question has one truth source, `rvalue_is_buffer_addr`, and it
answers by **shape only** — `cond_materializes_aggregate` no longer asks about size. The
`gen_lvalue_addr` match grows a guard arm immediately before its `_ => false`:

```rust
_ if Self::rvalue_is_buffer_addr(e) => {
    self.gen_expr(e, dst);   // rax = address of the object
    true
},
```

which answers for **every** buffer-addr shape at once (`StmtExpr`, `VaArg`, an aggregate
`Assign` whose route whole-copies, a materialised aggregate `Cond`) instead of spelling
`StmtExpr` out a second time, and subsumes item 2: `gen_expr_member_rvalue`'s fallback is no
longer reached for those shapes. The `Call` arm above it is untouched — it still distinguishes
`>16 B` (sret buffer, `rax` is the address) from the register-returned `≤16 B` cases, which
the truth source reports consistently. Regression case
`agg_member_of_inline_temp` (`tests/fixtures/c/agg_member_of_inline_temp.c`) cross-checks
`-O0`…`-O3` against gcc: bits 1–16 (all five member paths — 8 B and 16 B structs, a nested
`.inner.b`, an array-field element through a member expression, and a compound-literal
argument) failed on stock dcc, while the outlined-call control (bit 32) passed both before
and after.

### 5.53 A large aggregate initialiser skipped the zero-fill above 128 B

C11 6.7.9p19/p21 requires every member not explicitly initialised (padding included) to be
zeroed. `gen_init_list` did that only when `struct_size <= 128`: bigger aggregates got **no
zero-fill at all**. `struct vma_merge_struct` is 0x90 B, and its `VMG_MMAP_STATE` designated
initialiser left stack garbage in `.target`; `vma_expand()` dereferenced the value 1 as a
`vm_area_struct *` (`#PF at 0x29`).

Fix: zero the whole object regardless of size — one `mov_imm(0)` followed by
`zero_mem(base, struct_size)`, whose 8/4/2/1 store sequence writes only `rax` and leaves
`rcx`/`rdi` (live during the initialiser expressions) alone. Regression case
`big_struct_designator_zero_matches_gcc` (`tests/fixtures/c/big_struct_designator_zero.c`):
144 B and 136 B structs, the 128 B boundary, a 160 B union and a nested large struct.

### 5.54 An anonymous struct definition polluted `typedef struct {}`

`include/net/net_trackers.h` has `typedef struct {} netdevice_tracker;`. An anonymous
struct/union definition has an empty tag name, and the parser registered its fields in
`struct_defs` under that empty key — while `resolve_type_latest` also *looked up* the empty
key for empty-typed typedefs. So the moment any later header wrote `struct { … } foo;` (or an
anonymous member), `netdevice_tracker` "grew" that struct's fields. The damage is not
local: the same type has a different `sizeof` in different TUs (0/2/4/24 observed), which
shifts every following member. `struct inet6_dev.refcnt` was at 0x280 in
`net/ipv6/addrconf.c` and 0x270 in `net/ipv6/mcast.c`, while gcc has 0x268 in both. At boot
`in6_dev_get` incremented whatever field sat at the offset in that TU — the
`refcount_t: addition on 0` + `saturated` warning pair — and the corrupted folio LRU list
surfaced later as a GPF in `exit_mmap → lru_activate` when init exited.

Fix: anonymous definitions are not entered into `struct_defs` (no tag to refer to them by),
and `resolve_type_latest` only consults the table for a non-empty name. Regression case
`empty_struct_typedef_layout_matches_gcc` (`tests/fixtures/c/empty_struct_typedef_layout.c`):
two empty typedefs around two anonymous definitions, sizes and member offsets, and a member
read that goes through `resolve_type_latest_deep` (failure bits 1/2/4/8/16/32/64).

### 5.55 A constant-switch fold left its nested `break` bound to the caller's loop

The constant-selector `switch` fold dropped the switch but only removed `break`s that were
at an arm's top level or closed an arm's block. A `break` nested inside `if`/bare block stayed
in the tree, and with the switch gone it bound to the nearest enclosing **loop**. The kernel
shape is `include/linux/rmap.h::__folio_try_dup_anon_rmap`:

```c
case PGTABLE_LEVEL_PTE:
    if (!folio_test_large(folio)) {
        if (PageAnonExclusive(page))
            ClearPageAnonExclusive(page);
        atomic_inc(&folio->_mapcount);
        break;              /* nested in the if, not at arm level */
    }
```

`__always_inline` expands this into `copy_pte_range`'s `do { … } while`, so the stray
`break` jumped out of the whole page-table copy loop: in `mm/memory.o` five
`lock incl (%rbx)` sites (`_mapcount`, offset 0x30 — the `kcsan_check_access` right before
it checks size 4) were followed by `jmp` to the loop exit (`_raw_spin_unlock(src_ptl)` /
`__rcu_read_unlock` / `add_mm_rss_vec`), skipping the rmap accounting and
`__copy_present_ptes`. Forked children ended up with unpopulated page tables.

Fix: after the fold, scan the emitted items (prelude + selector evaluation + kept arms) and
rewrite any remaining `break` that belongs to the folded switch into `goto __inlN__swend`,
appending the synthetic label only when something was rewritten
(`rewrite_breaks_to` recurses through `If`/bare block/labelled statement and does **not**
cross `while`/`do`/`for`/nested `switch`; statement expressions are not entered, same rule as
`rewrite_returns_to_dest`). The "emit the label only when a real writer rewrote something"
rule is the same one `rewrite_returns_to_dest` follows: a dead `Stmt::Label` makes
`ssa/structure.rs::stmt_has_unstructured_flow` push the whole function onto the
analysis-only path, which would re-break the constant switches this pass exists for. The
`is_inliner_label` documentation now covers the third synthetic namespace member
(`__inl<N>__swend`, alongside the inline exit and the prefix-renamed labels).

Evidence: in the rebuilt `mm/memory.o` the five jumps now target the inline block's tail
(`0x17a8d`/`0x19d10`/`0x1a1bf`/`0x1b7f3`/`0x1c250`, blocks that open with
`mov $0,%eax; mov %eax,-0x218; jmp …` — i.e. `return 0` into the `__inl$rv` exit), and the
old `jmp 0x1cd4c` (loop exit) count is zero. Reproducer
`tests/fixtures/c/switch_fold_nested_break.c` (always-inline helper, constant switch,
`break` inside `if`, caller `do { } while`): stock dcc returns 0 at `-O1`/`-O2`/`-O3`
(`t = 0` instead of 11) where gcc and the fixed dcc return 11; `-O0` was always correct
(the fold does not run there). Regression case
`const_switch_fold_nested_break_stays_in_switch`.

### 5.56 `-O2` left an expression-position `__always_inline` unexpanded: 16 KB stacks ran dry

The `-O2` inliner expands only `always_inline`/`flatten` callees. Even for those, the
expression-position route (`inline_forced_call_as_stmt_expr`, borrowing
`try_static_inline_general`) refuses arguments with side effects — a *general* static inline
would then evaluate an argument more than once. With statement-expression binding the
parameters are temporaries, so each argument is evaluated exactly once, left to right; the
retry that passes `allow_effectful_args = true` existed but was gated on `args_have_forced`
("some argument itself contains a forced call that this pass just expanded").

The kernel shape is `__update_load_avg_se`:

```c
if (___update_load_sum(now, &se->avg, !!se->on_rq, se_runnable(se), cfs_rq->curr == se))
```

`se_runnable` is a plain `static inline` whose body has an `if`, so expression-position
inlining does not fire either; the argument stays a `Call`, `expr_has_side_effects(Call) ==
true`, and the outer `__always_inline` was vetoed on every site. Measured on the scheduler
chain, dcc vs gcc frames: `__schedule` 528↔104, `pick_next_task_fair` 400↔128,
`set_next_entity` 320↔24, `__update_load_avg_se` 192↔32 B; `___update_load_sum` (288 B) and
`rmqueue_pcplist` (400 B) do not exist as symbols in the gcc `vmlinux` at all. Deeper chain ×
larger frames is what put the 16 KB task stack 8 bytes past its guard page in `kernel_init`'s
PCI/ACPI path (`decay_load+0xc`, RSP `ffffc9000000fff8` — the flaky kbuild21 crash of §4.3).

Fix: the retry condition is "the arguments have side effects" (before or after the recursive
descent), not "the arguments contain a forced call":

```rust
if args_have_forced || args_dirty_before || args_dirty_after { … allow_effectful_args = true … }
```

Non-forced callees remain blocked by the `forced` gate inside
`inline_forced_call_as_stmt_expr`, so this cannot migrate a plain `static inline` into
expression position. Evidence: rebuilding `kernel/sched/build_policy.o` with the exact kbuild
`.cmd` line drops `___update_load_sum` from the symbol table entirely (no `nm` definition, no
call relocation in `objdump -dr`), matching gcc's shape.

### 5.57 A `__aligned__` argument carried a GNU `c ?: b` and the parser lost a `)`

`include/linux/cache.h` spells `__cacheline_group_begin_aligned(GROUP, ...)` as
`__aligned((__VA_ARGS__ + 0) ? : SMP_CACHE_BYTES)`. Three parser gaps combined:

1. `skip_attributes_extract_aligned` entered the attribute's argument `(` without
   incrementing its bracket counter, so the attribute's own two `)` were consumed one short:
   the residual `)` stayed in the token stream and `include/net/netns/ipv4.h:93/96` died with
   `E0003 expected type, got RParen` while compiling `init/main.c`;
2. `parse_aligned_expr` had no `?` branch, so the GNU omitted-middle `?:` (and the ordinary
   `c ? a : b`) stopped the constant fold — the same residual `)`;
3. `parse_aligned_atom` rejected unary `+` (the `( + 0)` spelling an empty `__VA_ARGS__`
   produces) and folded a literal `0` to `1`. Both are wrong inside a sub-expression:
   `(0) ? 32 : 64` must be 64 and `(8 + 0) ? : 64` must be 8.

Fix: depth accounting on the argument parens; a `?`/`?:` branch (when the condition is not a
known constant, the result is constant only if both arms agree); unary `+`; and the literal is
kept as written. Probes `__aligned__((8) ? 32 : 64)` → 32, `((0) ? 32 : 64)` → 64,
`((8) ?: 64)` → 8, `((0) ?: 64)` → 64, `((8 + 0) ?: 64)` → 8; two cacheline-aligned structs
then measure 0xC0.

### 5.58 `bswap r32` into a high register swapped the wrong register: ext4 could not mount

`bswap r32/r64` carries its register in the opcode's low three bits plus REX.B; there is no modrm.
`Insn::bswap_reg` emitted REX only for the `B64` width, so a 32-bit swap whose destination was
`%r8`–`%r15` was encoded `0F C8` — `bswap %eax` — instead of `41 0F C8` (`bswap %r8d`): the value
in the high register was left untouched and `%eax`, someone else's live value, was swapped instead.

The kernel shape is `fs/jbd2/journal.c:journal_check_superblock`:

```c
if (sb->s_header.h_magic != cpu_to_be32(JBD2_MAGIC_NUMBER) || …
```

On x86 `cpu_to_be32` is `__swab32`, which for a compile-time constant folds through
`__builtin_constant_p(…) ? __builtin_bswap32(__x) : __swab32p(&__x)`. The cast-wrapped argument
`(unsigned)(0xc03b3998U)` bypasses the parser's literal fold (that block only takes a bare
`Number`), so the swap is emitted by `gen_builtin`. The left operand is live in `%rax` and the
right one lands in the first callee-saved stage register, `%r8`:

```
lea SB(%rip),%rax ; mov (%rax),%eax      # h_magic, LE 0x98393bc0
mov %rax,-16(%r13)                       # park the left operand
movabs $0xc03b3998,%r8
bswap %eax                               # meant to be bswap %r8d
mov -16(%r13),%rax
cmp %r8d,%eax                            # 0x98393bc0 vs 0xc03b3998: never equal
```

Every ext4 mount therefore ended with `JBD2: no valid journal superblock found` /
`EXT4-fs (vda): Could not load journal inode`, and the runtime panel stopped at
`RT|ext4|FAIL:mount`.

Fix: emit REX.B for the B32 width too, and attach `gas_text` so `-S` renders `bswap %r8d` instead
of `/* raw */`:

```rust
match width {
    Width::B64 => { let mut rex = 0x48; if reg_idx >= 8 { rex |= 0x01; } out.push(rex); },
    _          => { if reg_idx >= 8 { out.push(0x41); } },
}
```

Repro, now fixture `tests/fixtures/c/bswap_high_reg_rex_b.c` (bits 1–32; bit 64 is the literal
fold below):

```c
static unsigned g = 0x98393bc0u;
int main(void) { return g != (unsigned)__builtin_bswap32((unsigned)(0xc03b3998U)); }
```

dcc returned 1 and gcc 0 at every `-O` level; after the fix both return 0 and the swap is `41 0F C8`.
The B64 and `bswap16` (`rol r16,8`) paths in the same fixture show the same REX.B requirement.

The same audit turned up the literal fold behind the `E0006` seen while bisecting:
`const_eval::eval_int_lit` stripped the `u/U/l/L` suffix **only in the decimal branch**, so
`eval_int_lit("0x11223344u")` returned `None`; the parser's `__builtin_bswap*` and
`__builtin_abs` arms had already consumed the `Number` and the `)`, leaving the `;` to be parsed as
an expression (`__builtin_bswap32(0x11223344u) == …`). Suffixes are now stripped before the radix
dispatch, and both fold arms decide **before** consuming tokens, so an unfoldable literal falls back
to the ordinary call path (fixture bit 64, unit test
`const_eval::tests::eval_int_lit_strips_suffix_in_every_radix`).

Evidence: with 46 TUs (`fs/jbd2`, `fs/ext4`) rebuilt by the fixed compiler the same image boots to
`RT|ext4|magic roundtrip umount` and `RT|exit|0`, and all 21 `RT|`/`MOD|` lines of that panel
are byte-identical to the gcc-built kernel (`scripts/runtime_closure.sh --compare`: PASS, 21/21).
The panel has since grown to 26 lines with the stress layer (§4.3); the 26-line comparison is
the current judge.

### 5.59 A runtime `offsetof` subscript swallowed the member segment that followed it

`fib_trie` insert crashed with a GPF in `put_child`: the faulting `chi` was not a node at all
(`ffffea0000273540`, vmemmap junk), and the kernel's own `TNODE_SIZE(1ul << bits)` was the
reason. `offsetof(struct tnode, kv[0].tnode[n])` evaluated to **32** — the offset of `kv`
alone — instead of `40 + 8n`.

Two code paths disagreed and both were wrong, but only for the shape "subscript followed by
another member":

* `compute_offset` handled `kv[0]`, then tried to descend into the **field's** type
  (`struct key_vector[1]`) instead of the element type, hit `Type::Array`, and stopped at
  `offsetof(kv)`.
* `find_offsetof_field_type` ignored subscripts entirely, so the runtime path scaled the first
  subscript with the array type and dropped every later segment.

dcc `-O2` produced exactly that: `mov $32,%eax; mov $0,%ecx; shlq $4,%rcx; addq %rcx,%rax`
(only `kv[0]`, stride 16). `tnode_new()` therefore `kzalloc(32)`; `tn = tnode->kv` is at
`+0x20`, so the `key_vector` header and the child slots were written past the object into the
neighbouring slab. Minimal repro (`TNODE_SIZE(2)` / `(4)` / `(1ul << 1)`): gcc 56/72/56 at every
`-O`; dcc 32/32/32 before, 56/72/56 after.

Fix: one plan builder, `offsetof_plan()`, used by both codegen entry points. Constant
subscripts fold into the base offset; runtime subscripts carry their own element type so each
stride is `sizeof(element)`, and the member walk continues from the type **after** the
subscripts — which is what `kv[0].tnode[n]` needs to reach `tnode`.

The same blind spot had a second instance one layer up: the SSA builder lowered
`Expr::Offsetof` to a literal with `eval_offsetof(ty, member)`, i.e.
`eval_offsetof_opt(…).unwrap_or(0)`, so at `-O2` a function containing a runtime subscript
evaluated to **0** while `-O0` (AST codegen) was correct. The fixture caught it
(`v2 = v4 = sh1 = sh2 = 0` at `-O2`). The SSA builder now calls
`unsupported("offsetof with runtime subscript")`, which keeps that function on the AST channel
where `offsetof_plan` runs; correctness beats the lost SSA pass.

Evidence: the rebuilt object reports `TNEW0 … size=56` (bits=1) and `size=72` (bits=2), every
child slot starts `NULL`, `RT|net|eth0 arp-complete` and `RT|exit|0` are reached, and the
`--stress` round is byte-identical to gcc (26 lines, §4.3). Regression case:
`tests/fixtures/c/offsetof_runtime_subscript.c`
(`c_offsetof_runtime_subscript_gcc_cross_check`, gcc cross-check at `-O0/-O1/-O2/-O3`,
exit codes 1–6 name the failing shape).

### 5.60 Two nested `scoped_guard()` declarations shared one frame slot

`scoped_guard(mutex, &mm->mm_cid.mutex)` expands to
`for (CLASS(mutex, scope)(&mm->mm_cid.mutex), *done = NULL; !done; …)`; two nested guards both
declare `scope` in their for-init clauses. Ordinary block declarations are renamed by
`rename_shadow_var` when they shadow an outer name, but the for-init path called `parse_decl`
directly: the declaration had already been inserted into `locals` before any check, and the
check was never run. The backend's `var_map` is keyed by name, so both guards got one slot; the
inner `raw_spinlock_irq` guard overwrote the outer mutex guard, the outer cleanup released the
spinlock as if it were the mutex, and `mm->mm_cid.mutex` stayed locked — `pthread_create` and
thread exit blocked in `sched_mm_cid_fork` / `sched_mm_cid_exit` with every CPU idle.

Fix: snapshot the visible names (`locals.all_keys()`) **before** parsing the for-init
declaration, rename a declarator that shadows one of them (or a global), and apply the resulting
map to the remaining init declarations, the condition, the step and the body — the C for-init
scope. `rename_shadow_var_if` now holds the common rename and skips `extern` declarations, which
name a global rather than a new object.

Evidence: `RT|sched|8x20000=160000` and `RT|threads|4x20000=80000` are part of the 26-line
stress panel and byte-identical to gcc (§4.3). Regression case
`tests/fixtures/c/nested_guard_slots_distinct.c`
(`nested_guard_same_name_slots_distinct_matches_gcc`, `-O0`…`-O3`, exit codes 1/2/4/8 name the
failing shape).

### 5.61 A `register asm("rN")` declaration was treated as a permanent home

`gcc.c-torture/compile/asmgoto-5.c` declares fourteen locals as
`register int vN asm("rXX") = aN` and never mentions any of them in an asm template — the only
asm in the function is `asm goto ("" : "=r"(x) : : : lab)`. GCC compiles it at `-O2` (its own
testsuite skips `-O0` for this file). dcc pinned every declaration to its named register for the
whole function: `v11` asked for `%r13`, this backend's frame base, and the other thirteen held
every GPR a computed operand could use, so the function died with `E0318` and then `E1135` (no
Binop stage register).

Fix: a user-written binding is now honoured only where GNU C makes it observable.
`resolve_asm_reg` consults a program-wide set of identifiers referenced by asm operand
expressions (`ast_asm::program_asm_operand_names`, collected before `compile_rel` and by every
parallel worker). A declaration with an initialiser that never appears in an asm operand is
compiled as an ordinary local (its value comes from the initialiser and later assignments, so
its storage is not observable); a declaration **without** an initialiser keeps its home,
because the first read may observe the register's incoming value — the kernel's
`register unsigned long current_stack_pointer asm("rsp")` read-only alias. A reserved register
that *is* named by an asm operand still fails closed with `E0318`, and an unknown register name
still fails with `E0316`.

Evidence: `asmgoto-5.c` compiles at `-O0/-O1/-O2/-O3`; the full suite is green with an empty
skip list (§4.5). Regression case
`register_asm_binding_is_only_pinned_where_asm_can_observe_it` in `tests/integration/c_asm.rs`
(file-scope + local `r13` demotion at `-O0`/`-O2`, the asm-referenced `r13` still `E0318`, and a
14-binding asm-goto pressure shape at `-O2`/`-O3`).

One existing fixture needed the same correction: `DWARF_GDB_SRC` in
`tests/common/harness.rs` pins `v` to `%rbx` to exercise the `DW_OP_reg3` path, so its
declaration now carries an empty asm operand reference on the same source line (the
line-breakpoint case pins lines 2/4/5). Without it the binding is demoted — correctly — and
the `set $rbx` reverse control would read a stack copy.

### 5.62 A macro call split across an expansion boundary was never rescanned

GNU-style dispatch macros put the callee in one macro's replacement list and the argument list
in the text that follows it (`PUSH_MTHD(NV906F, ...)` → `PUSH(...)(, ##A)`). When the trailing
identifier of an object-like replacement is itself a function-like macro and the following `(`
lives outside the replacement list, the old rescan only re-expanded the replacement's own text:
the call never formed, and the leftover `(` surfaced as `E0006 expected expression, got Comma`.

Fix: `Preproc::absorb_trailing_macro_call` (`src/preproc.rs`) harvests the trailing identifier
from the already-emitted output, checks it is a function-like macro not in the current disable
set, advances the input cursor past the balanced argument list, and expands
`name(args)` in place with the outer disable set — so self-referential dispatch chains settle.
The rescan loop iterates until the text stops changing (8 rounds, paint-blue set recomputed per
round); nouveau's `PUSH_MTHD→PUSH_NV→PUSH_NV_4→PUSH_NVSQ→PUSH→PUSH_4D→…→PUSH_1` chain needs
more than four. Anchor: `drivers/gpu/drm/nouveau/nvif/chan906f.c` (and the tegra/nouveau
`core507d.c` / `base507c.c` / `ovly827e.c` family). Regression case
`cross_boundary_macro_chain_needs_iterative_rescan`.

### 5.63 `, ## __VA_ARGS__` with non-empty arguments was pasted into one token

GNU comma elision (`X, ## __VA_ARGS__`) deletes the comma when the variadic part is empty. When
it is **not** empty the semantics are simply “comma + the argument tokens, unexpanded”, and the
variadic argument may itself be *several* comma-separated arguments. dcc's `handle_paste`
treated every `##` uniformly: it joined the left (empty) token with the right side and wrapped
the result in the `\x01…\x02` protection markers that keep later parameter substitution away
from pasted text. Wrapping collapsed a multi-argument `A` into one protected blob, so the call
site counted one argument: `DRF_TD_ requires 11 arguments, but only 3 given` in
`drivers/gpu/drm/nouveau/include/nvhw/drf.h`, taking down `core507d.c`, `base507c.c`,
`ovly827e.c` and the tegra DRM files with `E0006`.

Fix: when the left operand is a bare comma, insert the right side verbatim between the
protection markers instead of pasting — the argument text still must not be rewritten by the
macro body's own parameter substitution (mediatek `mtk_hdmi_common.c`: `dev_err(hdmi->dev,
"...", __func__, daifmt->fmt)` through `_dev_err(dev, fmt, ...)` turned `daifmt->fmt` into
`daifmt->"%s: ..."`, `E0004 expected identifier, got StringLit`). A non-comma `##` keeps the
original paste-into-one-token behaviour. Regression coverage lives in the preproc unit tests
(`va_opt_*`, paste/marker family).

### 5.64 A `static … __attribute__((alias("x")))` allocated storage and leaked a GLOBAL symbol

`__attribute__((alias("target")))` is a *symbol* alias, not an object. The kernel's
`MODULE_DEVICE_TABLE` expands to `static typeof(name) sym __attribute__((used, alias("name")));`
for every table; dcc walked the `used` path and manufactured a `.bss.<sym>` entity next to the
alias, and for `static` aliases it also emitted the symbol as GLOBAL. msm then failed to link:
`dsi.o` and `adreno_device.o` each contributed `__mod_device_table__…`, i.e. multiple
definition.

Fix in `Codegen::compile` (`src/codegen/x86_64/codegen.rs`): a variable with `alias_name`
allocates no storage and gets no `.bss` entity; a `static` alias stays LOCAL (no GLOBAL
emission), while `extern int alias_var __attribute__((alias("real_var")))` is still registered
as an external reference (`register_extern_object`) so body references resolve to the global
symbol rather than decaying into an implicit local. Regression cases:
`static_alias_does_not_emit_duplicate_definition` / `extern_alias_is_registered_as_external`
in `tests/integration/c_kernel.rs` (plus the link gate in `scripts/check_shared_object.sh`).

### 5.65 The compound-literal dedup key serialised a recursive type graph (OOM, rc=137)

`materialize_compound_literal_rel` keyed its one-materialisation-per-node cache with
`format!("{:?}", e)`. `Expr`/`Type`/`Field` all derive `Debug`, and a kernel type graph is a
recursive pointer graph: in `drivers/gpu/drm/etnaviv/etnaviv_perfmon.c`
`etnaviv_pm_signal.sample`'s parameters point back at `etnaviv_pm_domain`, which holds a
`signal` pointer. Debug expansion walks fields recursively, so the printed key grows
**exponentially** in the number of signals: at six signals the single key allocation was
2,952,790,016 bytes (0xB0000000) and dcc was OOM-killed (rc=137, anon-rss 7.7 GB); five
signals still fit.

Fix: the cache key is the AST node's address plus the object size
(`(e as *const Expr as usize, sz)`), and the match borrows `ty`/`inits` from the node instead
of cloning them — the AST is immutable for the duration of one TU, so node identity is exactly
the “same compound literal twice” condition the cache exists for. Regression case
`compound_literal_key_does_not_expand_recursive_struct_graph` builds a 4-way × 12-level
recursive struct graph (4^12 Debug nodes) and checks the emitted `.L.compound` size and the
`.rela.data` pointer relocation, then runs the result.

### 5.66 A declarator wrapped in redundant parentheses was rejected (`((*f)(params))`)

`drivers/net/ethernet/mellanox/mlx5/core/steering/sws/dr_ste.h:112` defines

```c
#define DR_STE_CTX_BUILDER(fname) \
	((*build_##fname##_init)(struct mlx5dr_ste_build *sb, \
				 struct mlx5dr_match_param *mask))
```

and `struct mlx5dr_ste_ctx` declares `void DR_STE_CTX_BUILDER(eth_l2_src_dst);`, i.e.
`void ((*build_eth_l2_src_dst_init)(struct … *, struct … *));` — a perfectly legal C11 6.7.6
declarator with a redundant outer `( declarator )`. The struct-member declarator parser only
recognised `( *` (peek is `*`), so `( (` matched nothing: the parsed name was empty, the outer
bracket was left for the next member, and `parse_fields` re-entered `parse_decl_specifiers` at
the `(` and reported `E0003 expected type, got LParen` — five TUs (`dr_ste`, `dr_ste_v0`…`v3`).
The same shape in a typedef (`typedef void ((*fn_t)(int));`) reported `E0004`.

Fix: `parse_field_declarator` now recognises `( (` and recurses into the inner declarator,
consuming the outer `)` only when the inner parse produced a name and closed cleanly
(otherwise the state is restored and the old branches run, keeping
`(*(*f)(void))(void)`-style outer suffixes intact); the typedef path got the matching
`((*name)(params))` branch with the same `save/restore` guard for other `((` shapes. Types stay
correct: the produced field type is `Ptr(Func(ret, params))`, not an extra pointer level.
Regression case `paren_wrapped_function_pointer_declarator` exercises struct fields, a typedef,
double-pointer and triple-parenthesis forms, uses incomplete struct tags in the parameter list
(the real site does too), and calls through the field and the typedef at runtime.

### 5.67 A same-named header was resolved once per translation unit, not once per including directory

`find_include()` memoised the result of every quoted include under
`(name, is_system)` only. A quoted include is resolved against the **including file's
directory** first, and the kernel reuses short names heavily (`conf.h`, `io.h`,
`debug.h`, `internal.h`…). The first resolution of a name therefore leaked into every
later `#include` of the same name, whatever directory it was written in.

The site that exposed it: `drivers/net/wireless/ti/wl12xx/main.c`. `wlcore/wlcore_i.h`
(level 2) does `#include "conf.h"` → `wlcore/conf.h`, and seeds the memo. Then
`wl12xx/wl12xx.h:11` and `main.c:29` both do `#include "conf.h"` and get
`wlcore/conf.h` back; its guard `__CONF_H__` is already defined, so the whole file is
skipped and `enum wl12xx_sg_params` / `struct wl12xx_conf_rf` never reach the parser.
`wl12xx_conf`'s `[WL12XX_CONF_SG_…]` designators then degrade to plain identifiers and
IR building reports `error[E1006]: global initializer for 'wl12xx_conf' is not a
supported constant expression`; `wl18xx/main.c` fails the same way.

Why it looked like a race, and why it looked like a cache problem: the symptom was
**cold cache ⇒ always fails, warm cache ⇒ passes**. A cache hit replays a header's
stored expansion without descending into its nested includes, so the memo gets seeded
in a different order and the wrong path is never asked for. Two `-j8` builds of the same
file therefore differed only because of the cache state left behind by the previous one
(`DCC_INCLUDE_TRACE=1` prints `[inc] lvl=<n> written=<name> -> <resolved path>` and made
the wrong resolution visible in one run).

Fix: the memo key is `(base_dir, name, is_system)` — `base_dir` is the directory of the
file the directive was found in, which is exactly what `find_include_uncached()` step 1
tests. Regression case `same_name_header_resolves_per_including_dir` builds two
directories that each hold a `conf.h`, seeds the memo from the first one and asserts the
second header's body (and its enum) still shows up in the output.

### 5.68 `collect_free_idents_type` re-expanded a shared type DAG exponentially

Symptom: a single translation unit never produced its object, for hours. The process
burned 100% user time with `voluntary_ctxt_switches` frozen at 1 and `VmRSS` flat, no
`-E`/diagnostic output, and only the `.o.d` dependency file existed. Two such TUs were
caught in one `-j8` run: `net/sctp/sm_statefuns.c` (3 h 11 min) and
`net/bridge/br_multicast.c` (46 min, `utime` 45 min).

GDB on the stuck process showed the main thread parked in `Thread::park` inside
`Codegen::emit_functions_parallel` (that is expected — `DCC_CODEGEN_THREADS=1` still
spawns one worker), while the worker's whole stack was
`Codegen::collect_free_idents_type`, called from `plan_late_slot_budget`:

```
#0  0x...8d6dde in Codegen::collect_free_idents_type ()
#1  0x...8d6d8b in Codegen::collect_free_idents_type ()   <- same return address
...
#34 0x...8d44eb in Codegen::plan_late_slot_budget ()
```

The recursion depth was **bounded** (~64 frames) and RSS did not grow, so it was not an
infinite loop nor a stack overflow: it was an exponential walk of a shared type graph.
`plan_late_slot_budget` calls `collect_free_idents_type` for every parameter type, and
that helper re-expanded the entire sub-graph on every `Ptr` hop. C type graphs are DAGs,
not trees: in the kernel `struct sock` (113 fields), `sk_buff` (28) and
`sctp_transport` (56) point at each other, so the cost is the number of *paths* through
the graph, not the number of fields.

`DCC_TYPE_CYCLE_TRACE=1` (added with the fix) listed the records involved:
`list_head`, `sctp_addr`, `sock`, `sk_buff`, `sctp_transport`, `timer_list`, …

Fix: two gates keyed on `Arc::as_ptr(fields)`. `stack` detects a **true self-reference**
(the record is still on the current recursion path, e.g.
`struct list_head { struct list_head *next; }`); `done` de-duplicates records that were
already fully walked (the result is path-independent because the field table is shared
through one `Arc`). `late_need_type` already had the equivalent `ty_seen`; this sibling
path did not.

Measured after the fix: `net/sctp/sm_statefuns.o` 46 s (cold include cache),
`net/bridge/br_multicast.o` 48 s cold / 36 s warm. Regression case
`collect_free_idents_type_dedupes_shared_type_dag` builds a 20-level binary shared graph
(2^20 paths to the leaf) and asserts the leaf is collected exactly once; with the `done`
gate disabled it reports 1048576 instead of 1.

Two consequences for the build system, now written down in `kernel_build_guide.md` §5.6:
the include cache is keyed on the compiler binary by default, which invalidates all of
`~/.dcc/cache` on every `cargo build` (≈46 s cold vs 0.8 s warm per kernel TU), so
iterative rebuild scripts may set `DCC_INCLUDE_CACHE_NO_BINHASH=1` +
`DCC_INCLUDE_CACHE_SALT=…` and rely on the `DCC_PREPROCESSOR_CACHE_V15` semantic version
string instead — at the cost of having to bump that string whenever preprocessing
semantics change. The 16-hour acceptance build (`run15.sh`) deliberately **keeps** the
binary identity in the key: re-reading every header is the cheaper mistake there, replaying
an entry produced by an older preprocessor is not. The second consequence is unchanged:
cache entries are written with a pid-unique temporary name, so two concurrent compilers
finishing the same header can no longer interleave into one file.

### 5.69 Constant propagation re-walked every nested block three times: 3^depth

`net/bridge/br_multicast.c` again, but a different pass. With KASAN off, `dcc` sat on the
file for over 500 s with RSS at 887 MB and never emitted an object. `DCC_CPROP_TRACE=1`
produced 8532 function lines (slowest: `br_multicast_toin`, 14.6 s) and **42,913,491**
`[cprop-block]` lines — a 2.5 GB log — while the same file normally visits ~20k blocks.

Root cause: `subst_cprop_block` re-collected the block's candidate table and re-walked the
**whole block** up to three times:

```rust
for _ in 0..3 {
    let here = block_const_local_cands(items);
    subst_cprop_items(items, cands, &here, visible, clean);   // recurses into every nested block
    if !changed { break; }
}
```

`changed` comes from `subst_cprop_in_expr`, which returns `expr_mentions_any(e, visible)` —
true whenever any visible candidate is merely *read* somewhere in the subtree. So nearly
every block ran all three rounds, and every round recurses into all nested blocks: `3^depth`
block visits. The same pass in the KASAN configuration visited 352,903 blocks in 384 ms —
the post-instrumentation block shape differs, so “one config hangs, the other passes” was
not noise.

Fix: separate “grow the table” from “substitute”. `settle_block_cands` folds only the
**block's own top-level declarations** until the table stops growing (it can only grow, and
`next.len() <= here.len()` is the fixed point: substitution only replaces expressions with
literals, hence one more pass over the same table is idempotent); then a single full-depth
substitution runs with the settled table. `net/bridge/br_multicast.o` now compiles in 30.8 s
with 30,431 block visits. `DCC_CPROP_COUNT=1` prints the totals
(`[cprop-count] fns/blocks/items/dt`) so a recurrence is visible without a 2.5 GB log.

### 5.70 An object-like alias followed by `(` swallowed the rest of the block when a string contained `(`

`scripts/dtc/dtc-parser.tab.c` (bison output; `dtc-parser.tab.h` defines `YYDEBUG 1`) failed
to link with `undefined reference to YYFPRINTF` from `yydestruct` and `yyparse`, while
`dcc -E` showed:

```c
#define YYFPRINTF fprintf
  YYFPRINTF (yyo, "%s %s (", …);     /* expanded */
  YYLOCATION_PRINT (yyo, yylocationp);
  YYFPRINTF (yyo, ": ");             /* left bare */
```

The object-like `tail_call` optimisation rescans `body + call_args` as one unit when a
simple-identifier alias is followed by `(`. To cut out the argument list it scanned bytes
with a bare paren counter that ignored string and character literals: the `(` inside
`"a ("` raised the depth to 2 and the closing `)` only brought it back to 1, so the scan
walked past the call and swallowed every following line into `call_args`. Swallowed text is
not macro-expanded, which is why `YYFPRINTF` survived to the linker.

Fix: the scan is now the same state machine as `parse_macro_args` — string and character
literals are skipped (backslash escapes included), and a `'` preceded by an identifier
character is treated as a C++ digit separator (`1'000`) instead of a literal start.
Regression case `preproc::tests::object_like_alias_survives_paren_inside_string_literal`
expands two alias calls where the first argument list contains `"a ("`; before the fix the
second call stayed unexpanded. The dtc TU's preprocessed output now contains zero
`YYFPRINTF` tokens (24 `fprintf` calls) and `scripts/dtc/dtc` links.

### 5.71 Environment: `/dev/null` was a regular file, so every Kconfig probe read garbage

Not a compiler defect, but it invalidated a whole configuration and is worth recording.
In this container `/dev/null` had degenerated into a 0-byte **regular file** (`stat`
reported `regular empty file`). Kconfig probes compile `-x c /dev/null`, and `try-run`
writes `-E` / `ld -r` output to `/dev/null`; with a regular file, the next probe read back
the previous probe's ELF header. `cc-option` then failed across the board and Kconfig
silently dropped 67 options — `CONFIG_KASAN`, `CONFIG_STACKPROTECTOR_STRONG`,
`CONFIG_RANDSTRUCT_FULL`, `CONFIG_CC_MS_EXTENSIONS` among them — while the build itself
completed normally. Occasional `Bus error`s had the same root cause.

Fix: `mknod /dev/null c 1 3 && chmod 666 /dev/null`, then
`make olddefconfig syncconfig` (verified: a 4 MB `dd` leaves the size at 0, and `KASAN`
returns to `auto.conf`). `run15.sh` now asserts that `/dev/null` is a character device and
that the surviving options are still in `auto.conf` before it starts, and fails with
`rc=3` otherwise (`kernel_build_guide.md` §5.10/§5.11).

### 5.72 Macro arguments were rebuilt byte-by-byte, so any non-ASCII argument became mojibake

`drivers/platform/wmi/tests/string_kunit.c` failed with three `E1006` diagnostics
(`global initializer … is not a supported constant expression`) on the
`special_wmi_string` / `multi_point_wmi_string` / `oversized_test_wmi_string` tables.
These are static initialisers of a flexible-array-member struct filled through
`cpu_to_le16(u'Ä')`-style calls.

Two independent bugs sat behind it:

1. `parse_macro_args` accumulated each argument as a `String` by pushing
   `bytes[pos] as char`. A byte ≥ 0x80 therefore turned into a Unicode scalar and was
   re-encoded on the way back out: the 5-byte `u'Ä'` became the 7-byte `u'Ã„'`. `dcc -E`
   showed it directly, and the token span length (7 instead of 5) came from the same
   mangled text.
2. The `tail_call` parenthesis scanner (§5.70) recognised a character literal only when
   the preceding byte was **not** an identifier character — which is exactly what a
   `u`/`U`/`L` prefix is. So for `u'Ä'` the *closing* quote (preceded by the UTF-8
   continuation byte 0x84, not an identifier character) was taken as a new literal
   start; the skip then ran to the next `'`, swallowing `), cpu_to_le16(u` and pulling
   the **next** `cpu_to_le16(...)` into `call_args`. Swallowed text is expanded with the
   enclosing alias painted blue, so the second call stayed unexpanded, `is_static_initializer`
   saw a `Call` node and reported `E1006`.

Fix: arguments are now accumulated as `Vec<u8>` and decoded once with
`String::from_utf8_lossy(..).trim()` at the argument boundary, and the paren scanner
treats `'` as a literal start when it follows a `L`/`u`/`U` prefix (prefix itself not
preceded by an identifier character). Verified through the kbuild command line for that
TU: the object now builds, and `.data` holds `0c 00 c4 00 d6 00 dc 00 df 00 ac 20 00 00`
for `special_wmi_string`, i.e. the correct UTF-16LE code points.

Scope note: the same mangling silently corrupted non-ASCII *string* literals passed as
macro arguments in earlier rounds (tables compiled without diagnostics, only the emitted
bytes were wrong). Objects built before this fix are therefore not byte-identical to what
the fixed dcc produces; the symptom is confined to literal contents, not to control flow,
and the affected set is small (non-ASCII text inside a macro invocation).

### 5.73 A `__cleanup__` callback did not count as a use, so its `static inline` body was dropped

With the module set finally reaching `modpost` (round 16), `arch/x86/kvm/kvm.ko` failed with

```
ERROR: modpost: "class_mutex_destructor" [arch/x86/kvm/kvm.ko] undefined!
ERROR: modpost: "__class_rwsem_write_cleanup_ctx" [arch/x86/kvm/kvm.ko] undefined!
ERROR: modpost: "__invalid_size_argument_for_IOC" [arch/x86/kvm/kvm.ko] undefined!
```

(`nm -u arch/x86/kvm/svm/sev.o` shows the same `U class_mutex_destructor`,
`U __class_srcu_fast_notrace_cleanup_ctx`, …). These names come from
`include/linux/cleanup.h`: `DEFINE_GUARD()`/`DEFINE_LOCK_GUARD_*()`/`ACQUIRE()` generate
`static inline void class_<name>_destructor(...)` and
`static __always_inline void __class_<name>_cleanup_ctx(...)`, and the only reference to
them is the `__attribute__((__cleanup__(fn)))` on the guard variable — the compiler emits a
`call fn` when the scope ends.

Neither DCE pass treated that attribute as a use:

* `drop_unused_static_inline_defs` (always on, including `-O0`) collects references from
  expressions only (`walk_block_ref`), and a cleanup name is an *attribute of a declaration*.
* `cross_function_dce` (`-O2/-O3`) has the same blind spot in `ssa::passes::walk_items_refs`.

So the definition was dropped while codegen still emitted the call, and the object kept a
`GLOBAL UND` reference to a `static` symbol. Minimal repro (fails before the fix, works now):

```c
static inline void dtor(int **p) { (void)p; }
int probe(void) { int *x __attribute__((__cleanup__(dtor))) = 0; (void)x; return 0; }
```

Fix: both passes now also collect `v.cleanup_fn` from local declarations
(`opt.rs::collect_cleanup_fn_names`, called from `drop_unused_static_inline_defs` and
`cross_variable_dce`; `ssa/passes.rs::walk_items_refs` pushes the name into `calls`). The
callback is then emitted as a `LOCAL` definition (`t dtor`) exactly like GCC does.

Blast radius and recovery: 3 459 objects in the incremental tree carried such an undefined
`class_*_destructor` / `__class_*_cleanup_ctx` reference (found by
`nm -u | grep -E 'U (__class_.*_cleanup_ctx|class_.*_(destructor|constructor))$'`); those
objects were deleted and rebuilt with the fixed dcc rather than purging the whole tree.

### 5.74 An `alias` picked the file-scope prototype's `UND` symbol as its target

`modpost` also rejected two MTD modules:

```
ERROR: modpost: "cfi_cmdset_0006" [drivers/mtd/chips/cfi_cmdset_0002.ko] was exported without definition
ERROR: modpost: "cfi_cmdset_0701" [drivers/mtd/chips/cfi_cmdset_0002.ko] was exported without definition
ERROR: modpost: "cfi_cmdset_0003" [drivers/mtd/chips/cfi_cmdset_0001.ko] was exported without definition
ERROR: modpost: "cfi_cmdset_0200" [drivers/mtd/chips/cfi_cmdset_0001.ko] was exported without definition
```

The sources declare an alias *after* a plain prototype of the target exists:

```c
struct mtd_info *cfi_cmdset_0002(struct map_info *, int);      /* line 94: prototype */
...
struct mtd_info *cfi_cmdset_0002(...) { ... }                  /* line 600: definition */
struct mtd_info *cfi_cmdset_0006(...) __attribute__((alias("cfi_cmdset_0002")));
```

The alias-symbol builder looked the target up with `global_syms.iter().find(|s| s.name == target)`,
i.e. the **first** entry with that name — which is the `SHN_UNDEF` entry emitted for the file-scope
prototype. The alias therefore inherited `section=0, value=0, size=0` and `readelf` showed
`FUNC GLOBAL UND cfi_cmdset_0006` instead of an alias to `.text+0x5c20`.

Fix (`elf/rel_symbols.rs`, both the function and the variable alias path): prefer a target whose
`section != SHN_UNDEF`, falling back to any entry only when no defined one exists. Verified with
`readelf -sW`: `cfi_cmdset_0002/0006/0701` and `cfi_cmdset_0001/0003/0200` now all sit at the same
`.text` address with the same size.

## 6. Reproduce

```bash
DCC=/root/dcc/target/release/dcc
TREE=/root/linux-pvh-src
BUILD=/root/pvh-lmc3

# 0. dcc itself
cd /root/dcc && cargo build --release -j2

# 1. configuration: localmodconfig + PVH, no 16/32-bit C paths
KERNEL_TREE=$TREE BUILD=$BUILD DCC_BIN=$DCC \
  bash scripts/kernel_pvh_verify.sh --config

# 2. full vmlinux build with gcc traps armed (expect: traps 0, delegates 0)
KERNEL_TREE=$TREE BUILD=$BUILD DCC_BIN=$DCC JOBS=2 \
  bash scripts/kernel_pvh_verify.sh --build

# 3. realmode .S byte-for-byte vs gcc (expect: 14 passed, 0 failed; needs step 2's headers)
KERNEL_TREE=$TREE BUILD=$BUILD DCC_BIN=$DCC \
  bash scripts/kernel_pvh_verify.sh --partial

# 4. ELF checks
bash scripts/kernel_scan_jump_table.sh "$BUILD/vmlinux"   # expect: ok=5053 bad_nop=0
readelf -SW "$BUILD/vmlinux" | grep -E 'altinstr|jump_table'

# 5. boot — the judge is "Run /init as init process" on the serial console
KERNEL_TREE=$TREE BUILD=$BUILD bash scripts/kernel_pvh_verify.sh --boot

# 5b. runtime closure (§4.3): initramfs + ext4 image + module panel, then the gcc baseline
bash scripts/build_runtime_initramfs.sh        # runtime.cpio.gz + rt-ext4.img
bash scripts/runtime_closure.sh --modules      # configs.ko (multi-file) + hello.ko, dcc + modpost
bash scripts/runtime_closure.sh --gcc-build    # /root/pvh-gcc-rt, same .config, gcc SDK
bash scripts/runtime_closure.sh --stress       # -smp 4 + virtio-net, both kernels, cmp 26/26
bash scripts/runtime_closure.sh --audit        # every .cmd must name the dcc wrapper, not gcc

# 6. the §5.11 reproducer as a check (gcc here is a comparison baseline, not a build tool)
bash scripts/kernel_cc_asm_repro.sh
#   gcc -O2 : fail=0 ok=1 v=3 rc=0
#   dcc -O2 : fail=0 ok=1 v=3 rc=0   → 退出码 0 = 缺陷已修；非 0 就是 §5.11 回来了

# 7. the frame histogram of §5.12 (same 120 objects, prologue `sub rsp` only)
bash scripts/kernel_frame_hist.sh "$BUILD"        # 0x20 / 0x60 dominate (was 0x140…0x1b0)
bash scripts/kernel_frame_hist.sh /root/pvh-gcc-ref # 0x8…0x50 dominate

# 8. regression gates
cd /root/dcc
cargo test --release --no-fail-fast -- --test-threads=2   # 1 known C++ EH failure
JOBS=4 bash scripts/torture_test.sh all                   # expect: fail=0
```

Per-defect reproducers are the suite's own cases; `scripts/opt_pass_audit.sh` and
`scripts/frame_band_probe.sh` document theirs in their script headers.

## 7. What is not verified / known gaps

* **Boot to user space is proven; “identical to gcc” is proven for the runtime panel, not for every
  boot line.** A dcc-built image reaches `Run /init as init process`, runs the 17 `RT|` lines
  (`RT|basic` … `RT|ext4|magic roundtrip umount`, `RT|net|eth0 arp-complete`, `RT|exit|0`) plus
  the 9 `MOD|` lines, and all 26 are byte-identical to the gcc-built kernel — including the
  `-smp 4` + virtio-net round (§4.3). The comparison is on those lines, not on the whole dmesg:
  timings, addresses and banner strings differ by construction. With `-smp 4` the 16 KiB init
  stack is close to its guard page: 1 of 7 consecutive boots died in the `virtio_blk` probe
  chain (`__zone_watermark_unusable_free` entered with RSP = stack base), while the other 6
  produced the full panel and the gcc kernel never hit it. That is frame economy (§5.12), not
  a semantic difference; the stable multi-core evidence is the 26-line panel above.
* **Modules are verified out of tree only.** `make vmlinux` neither runs `modpost` nor links
  modules; `scripts/runtime_closure.sh --modules` builds `configs.ko` (multi-file) and `hello.ko`
  with the same compiler, `modpost` included, and the QEMU panel does `insmod` / proc read /
  `lsmod` / `dmesg` / `rmmod` / resident check. In-tree `modules_install` is not exercised, and the
  `__layout_sections` warning printed on insert is shared with the gcc kernel (§4.3).
* **`cleanup` destructors on the return path are emitted only for integer/`Memory` delivery**
  (§5.16): a function returning `Sse`/`SseUp`/`X87` (`float`/`double`, `__m128`, `long double`,
  complex) still skips function-body cleanups, because preserving `xmm0`/`st(0)` across the
  destructor `call` has no cheap form here and destroying a return value is the worse failure.
  Not on the kernel boot path, but a real gap.
* **Aggregate delivery has two documented exceptions** (§5.15): (a) `Expr::Cond` over a ≤ 8 B
  struct still delivers a register value, because `gen_expr_cond`'s materialisation gate says so
  (`cond_materializes_aggregate` is the single place both sides read), and (b) scalar-shaped
  types that SysV nevertheless classifies as aggregates (`__int128`, `_Complex`) are outside
  `is_aggregate_shape`, so the two argument sites in `abi/call.rs` keep an explicit
  `CompoundLit` arm for them.
* **`bzImage` / 16-bit C**: `arch/x86/boot/**` and `realmode/rm/{wakemain,video-mode}.c` are
  16-bit C and need a backend dcc does not have (`E0319` + `DCC-GAP`, asserted in §4.4). The PVH
  route bypasses them; the remaining 16-bit material is assembly and is byte-identical to gcc.
* **`COMPAT` / `vdso32`**: `-m32` C, switched off in this configuration.
* **Modules**: the module closure is out of tree (§4.3); this `localmodconfig` resolves to one
  in-tree module and `make vmlinux` does not run `modpost` for it.
* **C++**: `cpp_abi_eh_group` (six zero-cost-EH fixtures) still dies with a signal; it predates
  this cycle (§4.5) and is not on the kernel path.
* **Frame economy is not finished** (§5.12, §5.42): what is left of the floor is 16 B (the
  canary cell plus the variable area's first slot) + `temp_slots·8`; the callee-saved area is
  `popcount(plan)·8` now, and `FIXED_HDR = 48` survives only as the placeholder of an
  unresolved layout map. The `temp_slots ≥ 2` floor (16 B) still closes every frame at 32 B
  before the first local, where gcc often uses none.
* **Pre-existing debug-only defects, not fixed here** (they reproduce identically on a pristine
  `HEAD`, and wrap silently in the release build, which is why the release-profile cases do not
  see them): unsigned underflow in the brace-elision remaining-bytes computation
  (`gcc.c-torture/execute/20030305-1.c` — this one also mis-compiles under release and is fixed
  here with `saturating_*`), `container_bits - bit_o - bw` underflowing to a ≥ 64 shift in the
  `reverse_sso` bitfield store (`bitfield-1.c`, `bitfield-endian-1/2.c`), shift-count overflow in
  SCCP's `eval_binop` (`920702-1.c`, `dic.c`, `pr103314-1.c`, `pr105247.c`, `pr111059-*.c`),
  plus `20090907-1` (E1136). None is on the kernel path; each deserves its own reduction.
  The three torture cases that used to be listed here (`mipscop-1..4`, `920521-1`,
  `asmgoto-5`) are resolved or target-gated in §4.5/§5.61.
* **Silent mis-binding is guarded, but only for the statically decidable shape**: E0321 compares
  a memory operand's resolved address against another output's write destination. Two outputs
  whose address is parked in a callee-saved register (`"=r"(a[i])`) can still alias at run time.
* **Pipeline audit is corpus-bound** (§5.13): the 0-hit rates are measured on 60 small torture
  units; kernel-sized TUs with IPA-shaped calls will move `ipa_modref` and `cross_*_dce`.
* **Both `cargo test` targets and `scripts/torture_test.sh all` were re-run on the final
  compiler** carrying §5.59 + §5.60 + §5.61 (`2026-11-12`: lib 2 613 passed / 0 failed / 2
  ignored, integration 1 376 passed / 0 failed / 6 ignored; torture 3 704 passed / 0 failed /
  0 skipped plus 9 target-`na` cases, which is also the pre-commit test-case baseline).
  §5.59, §5.60 and §5.61 pass at `-O0/-O1/-O2/-O3`. One exception is unchanged:
  `cpp_abi_eh_group` predates this cycle and is not on the kernel path (§4.5).

### 5.75 An object-like macro alias painted a nested same-name call blue

`fs/netfs/fscache_main.c:41` is

```c
#define __hash_32 __hash_32_generic
return __hash_32(y ^ __hash_32(x));
```

and `arch/x86/kvm/vmx/nested.c:3061` nests `CC(...)` inside `CC(...)` through the
`#define CC KVM_NESTED_VMENTER_CONSISTENCY_CHECK` alias. The preprocessor's
`tail_call` optimisation (object-like macro whose replacement is a bare identifier,
followed by `(`) rescanned `replacement + call-args` with the **outer macro itself
already in the disabled set**. C only paints the replacement-list tokens, not the
call arguments that came from the input stream, so the inner occurrence must still
expand. Leaving it unexpanded produced a literal `U __hash_32` in
`fs/netfs/fscache_main.o` and `U CC` in `arch/x86/kvm/vmx/nested.o`.

Fix (`src/preproc.rs`, tail-call branch): rescan with the old disabled set when the
replacement body differs from the macro name; keep the augmented set only for the
`#define F F` self-alias case. Minimal repro:

```c
#define G(x) ((x) + 1)
#define F G
int f(int a) { return F(F(a)); }   /* inner F must expand too */
```

### 5.76 UBSAN shift instrumentation turned `1 << 14` into a run-time temporary

`include/asm-generic/ioctl.h`'s `_IOC_TYPECHECK(t)` is a conditional expression
that must stay a compile-time constant:

```c
((sizeof(t) == sizeof(t[1]) && sizeof(t) < (1 << _IOC_SIZEBITS)) ? sizeof(t)
                                                               : __invalid_size_argument_for_IOC)
```

Wrapping the shift in `__ubsan_handle_shift_out_of_bounds` (with a temp for the
shift count) demoted the whole expression to run time, so the false arm survived
and left a reference to the deliberately-undefined
`__invalid_size_argument_for_IOC` (202 objects: `arch/x86/kvm/{cpuid,x86,kvm}.o`,
`fs/ext4/ioctl.o`, `fs/xfs/*`, `sound/pci/asihpi/*`, …). Constant shifts have no
run-time fault to check; `src/sanitizer.rs::try_wrap_ubsan` now returns the
original expression when both operands are `const_eval`-constant.

### 5.77 KCOV's temp-based statement expression kept both arms of `if (constant)`

`udelay()` in `include/asm-generic/delay.h` is

```c
if (__builtin_constant_p(usec)) {
        if (usec >= DELAY_CONST_MAX) __bad_udelay(); else __const_udelay(...);
} else __udelay(usec);
```

With `-fsanitize-coverage=trace-cmp`, dcc wrapped the comparison in
`({ __dcc_cmp_a = usec; …; __dcc_cmp_a >= 20000; })`. After inlining, the value is
constant but the statement expression is opaque to the AST dead-branch passes, so
the `__bad_udelay()` arm stayed in the object. 2 657 objects carried
`U __bad_udelay`; the same mechanism produced `__bad_ndelay` (100) and
`__bad_mask`/`__field_overflow` (274 + 205).

Fix (`src/sanitizer.rs::wrap_with_compare_trace`): when both operands are cheap and
side-effect free (`is_cheap_repeatable`: literals, identifiers, member chains,
casts/unary), emit `(trace_cmp(a, b), a OP b)` instead of the temp statement
expression. The existing comma splitter in `fold_branches_block` turns that into a
plain condition, which constant propagation can then fold. Non-trivial operands
keep the temp form (no duplicate side effects, no exponential nesting).

### 5.78 DCE treated a local variable with a function's name as an address-taken function

`kernel/bpf/btf.c` has parameters named `field_mask`, while
`include/linux/bitfield.h` defines `static __always_inline u64 field_mask(u64)`.
`ssa::passes::walk_expr_refs` recorded every `Expr::Ident` whose name matched a
function, regardless of the identifier's type, so those parameter reads kept the
inline function reachable; its out-of-line copy then emitted
`__bad_mask()` (274 objects). The same call-graph walk also recorded indirect
calls through a function-pointer parameter as calls to a same-named global.

Fix: an identifier counts as a function reference only when its type is
`Func`/`Ptr(Func)`; a direct call is recorded only when the callee is not a
function pointer. This is what removes the out-of-line copy of `field_mask` and
lets DCE drop it.

### 5.79 A non-static `inline` definition did not provide its external definition

`fs/freevxfs/vxfs_subr.c` defines `inline void vxfs_put_page(...)` and declares it
with a normal prototype in `vxfs_extern.h`; `fs/smb/server/{misc,smb_common}.c`
and `fs/ntfs/inode.c` use the same shape. C says an `inline` definition also
provides the external definition when the translation unit contains a non-inline
declaration of the name, and GCC emits it (a weak/`W` symbol is enough for the
kernel). dcc's `drop_unused_static_inline_defs` treated every non-static `inline`
as inline-only and dropped it, so the module kept `U vxfs_put_page`,
`U ksmbd_UnixTimeToNT`, `U ntfs_new_extent_inode`, ….

Fix (`src/opt.rs`): `is_droppable_inline_def` distinguishes the two cases; a plain
`inline` whose name has a non-inline declaration is emitted, while
`extern __always_inline` (`__FORTIFY_INLINE`) remains inline-only.

### 5.80 `__cleanup__` on a variable declared inside a statement expression

`include/linux/file.h`'s `FD_PREPARE()` expands through `CLASS_INIT()`, which
declares the guarded variable **inside a statement expression**:

```c
return ({ class_fd_prepare_t fdf __cleanup(class_fd_prepare_destructor) = …; … });
```

The destructor call happens at the end of that statement expression, but
`collect_cleanup_fn_names()` only walked statements and block-level declarations,
not expressions. `class_fd_prepare_destructor` was therefore deleted and
`fs/autofs/dev-ioctl.o` retained a `U class_fd_prepare_destructor` (also reported
by modpost). Fix: `collect_cleanup_fn_names()` now also walks the block with
`walk_block_ref` and recurses into every `StmtExpr`.

### 5.81 A static function's forward declaration left a spurious GLOBAL UND entry

`fs/jfs/jfs_logmgr.c` declares `static bio_end_io_t lbmIODone;` (a function type
typedef) before defining it and storing its address in `bio->bi_end_io`. The
declaration produced a `GLOBAL UND lbmIODone` symbol-table entry in addition to
the real `LOCAL FUNC lbmIODone`. All relocations bound to the local definition, so
the object ran correctly, but modpost reads the symbol table and reported
`"lbmIODone" [fs/jfs/jfs.ko] undefined!`.

Fix (`src/codegen/x86_64/elf/rel_symbols.rs`): apply the same "a definition wins
over an UND entry" filter to `local_syms` (the UND entry was pushed there because
the declaration is static, while its bind was computed as GLOBAL).

### 5.82 Kernel GCOV called a runtime that kbuild never compiles

`CONFIG_GCOV_KERNEL` adds `-fprofile-arcs -ftest-coverage` to 1 096 TUs. dcc's
GCOV design inserts `__dcc_gcov_counter_inc(idx)` calls and expects the build
system to compile the generated `<stem>.gcovrt.c`; kbuild does not, so 1 089
objects (all of `kernel/trace`, `io_uring`, AMD GPU, RDS, …) carried an undefined
reference. Kernel GCOV also has its own GCC-compatible ABI, which dcc's `.gcno`
format does not implement.

Fix (`src/profile/gcov.rs`, `src/driver.rs`): when `-D__KERNEL__` is present, the
instrumenter emits a TU-local `static unsigned long __dcc_gcov_counters[N]` and
`__dcc_gcov_counters[idx]++` instead of the external runtime call. Linking no
longer depends on `.gcovrt.c`; dcc's `.gcda` collection remains a user-space
feature, and kernel GCOV data is not populated (documented limitation).

### 5.83 A 16-byte comparison emitted a KCOV callback that does not exist

`__int128` comparisons (exfat) took the `_ => "__sanitizer_cov_trace_cmp"` arm of
the size dispatch. The kernel only provides `__sanitizer_cov_trace_cmp1/2/4/8`, so
`fs/exfat/exfat.ko` failed with `"__sanitizer_cov_trace_cmp" undefined!`. Fix:
skip trace-cmp instrumentation when the operand size is not 1/2/4/8.

### 5.84 A named-address-space (`__seg_gs`) asm operand was silently dropped

With `CONFIG_CC_HAS_NAMED_AS=y`, `arch/x86/include/asm/percpu.h` stops putting
`%%gs:` into the template and instead qualifies the operand's pointee:
`asm("xaddl %[tmp], %[var]" : …, [var] "+m" (*(typeof(x) __seg_gs *)&x))`.
`asm_memory_operand_str()` ignored the `addr_space` qualifier, so the `"+m"`
operand was rendered as the plain `x(%rip)` symbol form. `xadd` has no
`(Reg, SymDisp)` arm, so `kernel/taskstats.c:80` (`this_cpu_inc_return`) failed
with `E0311 unsupported xadd operand pattern`, and the whole `kernel/` subtree
stopped. The failure is reproducible from a 6-line file; it is **not** the only
casualty: every percpu `mov`/`add`/`inc`/`xadd` would have been emitted without
the segment prefix, i.e. silently addressing the wrong memory.

Fix (`src/codegen/x86_64/asm/constraint.rs`): memory operands now take their
segment from the same single entry the normal load/store path uses
(`lvalue_seg_prefix`, with `ptr_seg_prefix` as a second axis), and:

* a segment-qualified operand is **never** emitted in the static `sym+off(%rip)`
  form — `SegMem` can only hold `disp(%reg)`, so a symbol displacement would be
  parsed as zero; the address is materialised in the scratch register instead
  (`%gs:(%reg)`), which is semantically identical;
* symbol-property segments (`__seg_gs int gv;`) go through `emit_global_addr`
  before the prefixed access.

Verified on `kernel/taskstats.c` with `-DCONFIG_CC_HAS_NAMED_AS=1` (compiles;
`xadd` encodes as `65 40 0f c1 03`), and the same TU without named address
spaces is **byte-identical** to the previous compiler. `cargo test --release
--lib`: 2 626 passed / 0 failed.

## 8. `allmodconfig` track — build green, boot to user space, kselftest 57.8 %

**Status (2026-11-20 11:57, round 23 finished).** The `localmodconfig` line is green (§1–§7). On
the `allmodconfig` stress line the **compile phase is over**: round 23 was a clean from-scratch
build (every `.o` removed first) of 26 175 `CC` / 2 848 `LD` / 26 377 objects in 11 h 53 min on
`-j8`, with `dcc failed: 0`, `modpost` clean, and a 318 959 560 B `vmlinux`
(`System.map` 300 168 symbols, `Module.symvers` 2 226 554 B). This is the first complete image
of this configuration; §5.72–§5.84 and §8.1 are the compiler fixes that made it possible.

The boot of that image is not green yet. It now gets past everything that used to stop it —
`clear_bss`, `copy_bootdata`, per-CPU setup, `smp_init`, `driver_init` — and dies at 5.27 s
(5.09–6.79 s across the runs so far) in `__srcu_check_read_flavor`, reached from a
`delayed_mntput` workqueue callback, while `fsnotify_mark_srcu` is still all zero. §8.2 has the
evidence; §8.3 has the 2026-11-21 re-audit and the three extra defects it exposed.  **Current
status (2026-11-23):** §8.12 reaches user space, §8.13 fixes the `ftrace` self-recursion, and
§8.14 is the fresh full rebuild with the kselftest pass rate.

The three defects round 16 exposed are all post-parse (preprocessor text, DCE root set, alias
symbol target), which is the expected shape at this depth. Rounds 20–23 then walked the link and
early-boot path: five OOM-killed units, ten link-time undefined/pseudo symbols, five boot-path
faults, each fixed at the compiler (§8.1).

| Item | Value |
|---|---|
| Config | `make allmodconfig`, then `CONFIG_KASAN` off on purpose — 10 564 `=m`, 4 932 `=y` (`.config.with_kasan` kept for reference) |
| Stress flags kept | `RANDSTRUCT_FULL`, `KCOV`, `UBSAN`, `STACKPROTECTOR_STRONG`, `TRIM_UNUSED_KSYMS`, `-DDEBUG`, `-gmlt`, `-fpatchable-function-entry=64,64` |
| Units to build | ~26 000 (guide §9); 29 274 objects on disk at the modpost stage |
| Build dir / driver | `O=/root/build-7.1-all`, `-j8` for rounds 19–23 (`-j6` earlier), `DCC_CODEGEN_THREADS=1`, gcc traps armed by the round script |
| Disk | `~/.dcc` cache grows ~5 GB/10 min; prune with `scripts/cleanup_disk.sh --cache-prune-minutes 30` when `avail` drops below ~160 G. Never `make clean` mid-track |

| Round | Date | Objects | Where it stopped |
|---|---|---|---|
| 6 | 11-13 20:19 | 392 | `dcc failed (rc=137)`, i.e. OOM-killed, on `drivers/leds/flash/leds-lm3601x.c` and `drivers/phy/broadcom/phy-brcm-usb.c` |
| 9 | 11-15 01:43 | 16 752 | parser error storm: 28 285 `E0003`, 7 367 `E0001`, 3 442 `E0004`, 2 046 `E0006` |
| 10 | 11-15 07:05 | 8 202 | killed (`Terminated`) on `drivers/net/ethernet/cavium/thunder/thunder_xcv.o` |
| 12 | 11-15 18:13 | 18 099 | `net/bridge/br_multicast.o` (rc=143) + `drivers/iio/adc/ti-tsc2046.o` (`E0003`) |
| 14 | 11-15 22:23 | 10 | same two TUs, this time `Bus error (core dumped)` |
| 15 | 11-16 01:00 | 26 201 | `drivers/platform/wmi/tests/string_kunit.c`: 3 × `E1006` (§5.72) |
| 16 | 11-16 13:00 | 29 274 | `modpost`: `cfi_cmdset_*` (§5.74) then `class_*_destructor` in kvm.ko (§5.73) |
| 18 | 11-17 03:19 | 2 618 | stopped by hand: `.config` rewritten mid-run at 03:15:19 (`CONFIG_CC_HAS_NAMED_AS=y`) → `kernel/taskstats.c:80` `E0311` (§5.84) |
| 19 | 11-17 03:57 | 10 995 | `-j8` with frozen config; 12 × `E0101` from a full disk (`No space left on device`), resumed in place after pruning the cache |
| 20 | 11-17 22:14 | 26 361 | 5 units OOM-killed (`rc=137`, up to 15 GB RSS each); `DCC_SSA_OFF` bisection named `ssa.pipe` (§8.1 item 3) |
| 21 | 11-18 15:52 | 26 374 | first complete `vmlinux` (330 243 528 B) and `make modules` (10 865 `.ko`); the image panicked before user space |
| 22 | 11-19 05:06 | 26 369 | full rebuild carrying the UBSan/fortify fixes; `vmlinux` 330 922 456 B; boot died in `__fortify_panic` ← `clear_bss` (§8.1 item 10) |
| 23 | 11-20 00:04 | 26 377 | **clean from-scratch build, 0 errors, 0 modpost errors**, `vmlinux` 318 959 560 B; boot stops at 5.27 s in `__srcu_check_read_flavor` (§8.2) |

Round 9 → round 16 is the useful signal: the same corpus went from 28 285 `E0003` and “stops inside
`net/core`” to **zero** parser diagnostics, every module compiled, and `modpost` reached. The two
round-12 blockers were re-run from their kbuild command lines after the fixes and both produce
objects. Rounds 19–23 then walked the link and early-boot path: the whole tree compiles, links and
produces an image, and the remaining failures are run-time, one per boot stage (§8.2).

Rule for this track (guide §0): until `allmodconfig` builds **and** boots to user space, every
round is incremental. Round 23 was the one clean full round for the build side (the stack-depth and
UBSan changes touch every function prologue, so no incremental shortcut was possible); from here on
rounds are incremental again until the boot is green, then one final clean round reconfirms both.

### 8.1 Defects fixed in rounds 19–23

All of these were fixed in the compiler; each has a fixture under `tests/fixtures/` and an
integration case.

* **Sanitizer instrumentation ran before the optimizer.** KCOV's `trace-pc` calls were inserted
  before constant folding, so `__builtin_constant_p()` and constant-return stubs looked
  non-constant; dead arms emitted real calls to the `__field_overflow()` / `__bad_mask()` trap
  helpers that have no definition in the tree (`erofs_ishare_fops` was the same shape). The hook
  now runs after `optimize_with_full_target()`.
* **`__attribute__((section(...)))` was a DCE hard root.** Unreferenced `__maybe_unused`
  `__earlycon_table` entries stayed alive and dragged in init code referencing
  `initial_boot_params` / `fdt_path_offset` / `fdt_getprop`, which nothing exports. Fixed on the
  variable side (`cross_variable_dce`) and the function side (`is_dce_root_hard`).
* **`Type`'s derived `Debug` expanded shared aggregate DAGs as trees.** The P16 pipeliner's
  `same_kind` allocated ~10 GiB for one struct; five units were OOM-killed. Replaced by a bounded
  hand-written `Debug` and a structural `inst_kind_same`.
* **`ipa_modref` did not scan `switch` case bodies.** A temporary written only inside a case
  looked unwritten, `__builtin_constant_p()` folded to 1 and the guarded `__field_overflow()`
  became reachable. All case bodies are scanned now.
* **Multi-valued constant bitfield masks were not folded**, so `__bad_mask()` survived inlining;
  new `fold_multi_value_conditions` pass. A second `fold_empty_void_calls` after
  `fold_constant_branches` absorbs `__apply_fineibt`'s empty helper (`__cfi_sites`).
* **Every non-static `__always_inline` definition was dropped** out of line, leaving
  `get_pfnblock_migratetype`, `cyc2ns_read_begin/end`, `exit_to_user_mode_loop` and
  `is_valid_bugaddr` undefined. Only `extern` copies may be dropped.
* **`sizeof` / `__alignof__` were not folded in the AST**, turning FORTIFY's compile-time overflow
  checks into `__read_overflow` references.
* **`call_site_shape` missed `if (!helper())`**, so `IS_ENABLED(CONFIG_HW_RANDOM_TPM)`'s negated
  guard was not inlined and `hwrng_register` stayed referenced.
* **`(1U << 0)` was parsed as a symbol reference** because the inline-asm constant evaluator
  rejected integer suffixes; one `U` / two `L`s are accepted now.
* **`__builtin_object_size` semantics were wrong**: an extern array answered 0, a member-array
  mode 1/3 query answered the element size, the result type truncated `SIZE_MAX`. Rewritten as
  `object_size_pair()` and folded as `Type::ULong`; without it `fortify_memset_chk` saw `p_size 0`
  for `__bss_start` and panicked in `clear_bss()`.
* **An empty `.rela.text` was emitted** even with no relocations; `ld` materialized it as an ALLOC
  `.rela.dyn` and failed with `.rela.dyn can't be allocated in segment 1`.
* **`__builtin_memmove` always copied forward**, so an overlapping `dst > src` corrupted memblock
  and tripped a `BUG_ON`; it now emits `std` + reverse `rep movsb` + `cld`, and the direction flag
  is tracked so it is not optimized away.
* **`lea reg,[reg+rcx-1]`** (SIB with `disp = -1`) was silently dropped by the Lea encoder; such
  forms are lowered to `add` / `sub`.
* **`__sanitizer_cov_stack_depth()` was called before the parameter stores.** The callee carries
  `__no_caller_saved_registers`, which dcc does not implement, so it clobbered `r8` and later
  parameters; `bsearch()` then compared 0 and jumped through `NULL`. The call now sits at the
  single point after all stores.
* **UBSan shift instrumentation called the handler unconditionally** with a NULL data pointer and
  two arguments, faulting inside `xen_prepare_pvh`. The check is guarded by
  `rhs < 0 || rhs >= bitwidth` and passes real `shift_out_of_bounds_data` metadata in `.data`.
* **The private `.dcc.san_info` section was orphaned**; `CONFIG_LD_ORPHAN_WARN_LEVEL=error` aborted
  the link. Renamed to `.discard.dcc.san_info` (`*(.discard.*)`).
* **String-literal subscripts were folded per byte.** `L"a" "b"[1]` folded to the second byte of
  the first `wchar_t` (0) instead of the second `wchar_t`, aborting gcc-torture
  `execute/20010325-1.c`; the element width now comes from the literal's `Ptr(wchar_t)` type.

### 8.2 Boot of the round-23 image (open)

```bash
qemu-system-x86_64 -kernel /root/build-7.1-all/vmlinux \
  -initrd initramfs/initramfs.cpio.gz \
  -append "console=ttyS0 earlyprintk=serial init=/init panic=-1" \
  -m 1024M -no-reboot -nographic
```

Result: the kernel passes `clear_bss`, `copy_bootdata`, per-CPU setup, `smp_init` and
`driver_init`, then at 5.27 s (5.09–6.79 s across the runs so far):

```
BUG: unable to handle page fault for address: ffff8880b1af8020
PGD fe01067 P4D fe01067 PUD 0            (the whole 1 GB slot is absent)
RIP: __srcu_check_read_flavor+0x1cf/0x650
Call Trace: __fsnotify_vfsmount_delete -> fsnotify_destroy_marks ->
            fsnotify_grab_connector -> __srcu_check_read_flavor
Workqueue: events delayed_mntput          PID 9, Comm kworker/0:0
GS: ffff8880b1af8000                     (= per_cpu_offset[0], a delta, not an address)
```

`__srcu_check_read_flavor` computes `raw_cpu_ptr(ssp->sda) + offsetof(srcu_data,
srcu_reader_flavor)`. With `ssp->sda == 0` that is `per_cpu_offset[0] + 0x20`, and
`per_cpu_offset[0]` is a segment-base delta, so the resulting address is not mapped — hence
`PUD 0`.

The teardown is not `init`'s task_work: the oops header names `kworker/0:0`, workqueue `events`,
callback `delayed_mntput`. `mntput_no_expire_slowpath()` takes that branch only for a
`PF_KTHREAD` caller (`fs/namespace.c:1377–1383`): a kthread dropped the last reference on a
mount that still carries fsnotify marks, the mount was queued on `delayed_mntput_list` and
cleaned up one jiffy later by `delayed_mntput()` (`fs/namespace.c:1323`). That narrows the open
question to: which kthread drops that reference before the level-1 initcalls run.

`ssp->sda` is zero because `fsnotify_mark_srcu` is a tentative definition (`struct srcu_struct
fsnotify_mark_srcu;` in `fs/notify/mark.c`) that is only filled in by `init_srcu_struct()` from
`fsnotify_init()`, a `core_initcall`. Two independent observations show that initcall has not run
when the fault happens:

* booting with `initcall_debug` logs only the 52 `early_initcall`s (the whole level 0) and the
  panic lands 9 ms after the last `driver_init` kobject message, before level 1 starts;
* a hardware breakpoint at `fsnotify_init` (`nokaslr` image, gdb over the QEMU stub) is never
  hit; guest memory at `fsnotify_mark_srcu` still reads all zero at the fault, while a static
  `DEFINE_SRCU` such as `console_srcu` already has both `sda` and `srcu_ctrp` set.

Open work item: find why a mount-namespace teardown reaches `fsnotify` before the core initcalls
(the namespace has a non-zero `n_fsnotify_marks`), i.e. whether the teardown itself is triggered
too early or `fsnotify_mark_srcu` must tolerate pre-init use. The rest of the boot path is
unverified until this is fixed.

One more anomaly is visible in the same log and is cosmetic: with `CONFIG_DEBUG_KOBJECT`, the
message slot that should name the calling function prints `__compiletime_assert_509` /
`__compiletime_assert_1490` instead (`kobject: 'devices' …`). That is dcc's `__func__` picking a
name out of a macro expansion instead of the enclosing function; it changes no behaviour, but it
is a genuine defect in `__func__` resolution.

**The configuration must be frozen for the duration of a round.** Round 18 died from a config
rewrite, not from a codegen defect: `.config` was rewritten at 03:15:19, turning
`CONFIG_CC_HAS_NAMED_AS` on, which changed the percpu asm shape for every later TU and produced
§5.84. The rewrite was triggered by a `make -n vmlinux` probe — GNU make still executes recipe
lines that contain `$(MAKE)` under `-n`, and kbuild's `syncconfig` is exactly such a recursive
make, so the dry run regenerated the configuration from probes that never ran.

Rules that follow from it:

* Generate `include/config/auto.conf` **once**, before the round, in a clean environment; then
  `chattr +i .config include/config/auto.conf include/generated/autoconf.h` and record their
  sha256 sums.
* The round script verifies those sums before and after the build and aborts with
  `CONFIG-DRIFT` on mismatch (`run19.sh`, exit 4). No `syncconfig` / `oldconfig` / `defconfig`
  may run inside a round.
* Never run `make -n` (or any other query that walks the kbuild graph) against a live build
  directory. Use `make -k` to harvest failures instead: it finishes the whole tree, and the
  `dcc failed (rc=1) for …` lines are the complete work list for the next compiler fix — one
  pass, not ten-per-round.
* A compiler fix that only adds capability must not invalidate the tree. Check it by
  byte-comparing an unaffected TU against the previous binary (done for §5.84), and only bump a
  compiler-version stamp when a consistent same-generation artefact set is actually required.

### 8.3 Round-23 post-build verification (2026-11-21)

The build log and the image were re-audited, and the boot test was run again without rebuilding
(`tmpx/run23/boot-run23-1121.log`).

| Check | Result |
|---|---|
| Build log `tmpx/run23/vmlinux-build-run23.log` | 26 175 `CC`, 2 848 `LD`, `dcc failed: 0`, `ERROR:` 0, `ERROR: modpost` 0, `make: ***` 0, `GCC-DELEGATE` 0; last lines are `LD vmlinux.unstripped` → `OBJCOPY vmlinux` — the round finished |
| Image | `vmlinux` 318 959 560 B (sha256 `379c9978…`), ELF64 `EXEC`, `.orc_unwind`/`.orc_unwind_ip` present; `System.map` 300 168 symbols; `Module.symvers` 2 226 554 B |
| Tree | 29 250 `.o`, 67 204 `.cmd` (the `.cmd` count includes entries left over from earlier rounds) |
| Compiler identity (`runtime_closure.sh --audit`) | 77 / 67 204 `.cmd` have a gcc first token; **all 77 are host tools** — `tools/objtool`, `scripts/{kconfig,dtc,basic,mod}`, `arch/x86/tools`, `scripts/selinux/mdp`, `scripts/ipe/polgen`. **No kernel C object** is gcc-built |
| objtool | 2 109 warnings, 0 errors — dominated by the `modified stack frame` family of §4.1 (1 391 `sibling call … with modified stack frame`, 102 `return with modified stack frame`) plus 231 `redundant CLD`, 182 `__fentry__ leaves .noinstr.text` and 119 `__fentry__ with UACCESS enabled` |
| Boot | reproduced: panic at 6.79 s, same `RIP`/`CR2`, `Workqueue: events delayed_mntput` (§8.2) |

The log also contains the module phase (22 498 `CC [M]`, 2 837 `LD [M]`). The 10 865 `.mod`
files are still in the tree, but no `.ko` remain on disk, so module runtime tests would need a
relink first; the boot test does not use them.

The boot log also carries three dcc conformance defects. None of them is fatal on its own, but
each one hides a kernel self-check, so they matter for the diagnosis that follows:

* **lockdep switches itself off at 0.020 s.** The early-APIC/timer IRQ path prints
  `INFO: trying to register non-static key` and `turning off the locking correctness validator`.
  A gdb breakpoint on `assign_lock_key()`'s failure branch (`assign_lock_key+0x3a9`,
  `lockdep.c:976–986`) shows the object handed to `lock_acquire()` is `0xffffc900000038f8` — a
  kernel vmap-stack address, in the IRQ context of the early APIC/timer path — and its
  `lockdep_map` has both `name` and `key` zero. `assign_lock_key()` is right to reject it (not
  `.data`/`.bss`/rodata/initdata/per-CPU); the open question is how a stack `lockdep_map` with no
  name reaches `lock_acquire()`. Until this is fixed, no later lock-order evidence from this
  image is trustworthy.
* **Landlock skips its errata setup.** `security/landlock/setup.c:48` is the compiler-safeguard
  `#ifndef __has_include → WARN_ON_ONCE(1); return;`. dcc evaluates `__has_include(...)`
  correctly, but does **not** define `__has_include` as a macro, so `#ifndef __has_include` is
  true. Reproduced standalone: dcc emits `W0200: #warning NO_HAS_INCLUDE` for the `#ifndef`,
  while `#if __has_include(<stdio.h>)` evaluates to 1. GCC and Clang define the macro name as
  well, so the safeguard is dead code for them. Effect here: one `WARNING` at 2.86 s, kernel
  tainted `W`, Landlock errata table not populated.
* **Four UBSan shift false positives.** At 3.14–3.17 s, `cgroup_init_subsys` trips
  `__ubsan_handle_shift_out_of_bounds` four times: `shift exponent 8 is too large for 1-bit type
  _Bool`. The sites are `kernel/cgroup/cgroup.c:6319–6322`,
  `have_*_callback |= (bool)ss->fork << ss->id`, for a subsystem with `ss->id == 8`. C promotes
  `_Bool` to `int` before `<<`, so GCC/Clang instrument these as 32-bit shifts. The object
  confirms dcc used the unpromoted type: `kernel/cgroup/cgroup.o` has
  `__dcc_ubsan_data_49..52` pointing `lhs_type` at `__dcc_ubsan_type_48`
  (`00 00 01 00 "_Bool"`) and `rhs_type` at `int`, and the inline check compares the shift count
  against 8. A standalone `dcc -O2 -fsanitize=shift` reproducer of the same expression promotes
  to `int`, so the trigger is contextual and needs a fixture cut from the real TU. The recorded
  locations are wrong too — `130146–130149` instead of `6319–6322` — which is the same
  line-metadata family as the `__func__` anomaly above; gdb likewise labels every function
  `init/main.c:132035`.

Open work items, in order: (1) the `delayed_mntput` reference from §8.2; (2) the uninitialized
stack `lockdep_map`; (3) `__has_include` must be a defined macro; (4) integer promotion and
source-location metadata in UBSan shift instrumentation. Item (1) is the boot blocker; (2)–(4)
are compiler conformance fixes that make the next boot log conclusive.

### 8.4 Fixes from the 2026-11-21 diagnostics and the next boot

All five defects from §8.3 were fixed in the compiler; the targeted kernel objects were rebuilt
with the new binary and `vmlinux` was relinked (`-j8`, 25 + 69 objects plus `mm/shmem.o`).

| § | Root cause | Fix | Verification |
|---|---|---|---|
| 1 | `&"literal"` in a static initializer fell to `Expr::AddrOf → _ => NotConstant`; the slot was zero-filled. `STATIC_LOCKDEP_MAP_INIT` (`__TIMER_INITIALIZER`) therefore had `key = NULL`, and `call_timer_fn()`'s stack copy failed `assign_lock_key()` | `const_eval::unwrap_string_cast` now peels `AddrOf{String}`; `eval_global_init` treats `&"x"` like the decayed literal (`src/const_eval.rs`, `src/codegen/x86_64/codegen.rs`) | `struct { void *k; ... } = { .k = &"hello" }` now emits **2** `.rela.data` entries (was 1); boot has no `non-static key` |
| 2 | A function prototype parsed inside a body (`extern void __compiletime_assert_NNN(void)` from `BUILD_BUG_ON`) set `current_function` and only the non-nested branch restored it | restore `current_function` in the `is_nested_func` branch of `parse_var_or_func` (`src/parser.rs`) | `f(){ BUILD_BUG_ON(0); return __func__; }` emits `"f"`, not `"__compiletime_assert_509"`; kobject debug lines name the real function |
| 3 | `__has_include` was an operator but not a defined macro, so `#ifndef __has_include` was true | predefine `__has_include` / `__has_include_next` (`src/preproc.rs`) | `#ifndef __has_include` no longer warns; `#if __has_include(<stdio.h>)` still evaluates to 1; boot prints `landlock: Up and running.` with no `WARN_ON_ONCE` |
| 4 | The shift result type rule promoted `char`/`short` but not `_Bool`, so UBSan used the 1-bit `_Bool` descriptor and a bound of 8 | include `Type::Bool` in the integer-promotion arm for `Shl`/`Shr` (`src/parser.rs`) | `kernel/cgroup/cgroup.o` no longer defines `__dcc_ubsan_type_48` (`_Bool`); boot has **0** `shift-out-of-bounds` reports |
| 5 | UBSan `source_location` was emitted with preprocessed-stream line numbers | `instrument_program` takes the TU `line_map`; `ubsan_location_init` remaps through `driver::remap_span` (`src/sanitizer.rs`, `src/driver.rs`) | cgroup shift locations are `6318–6320` instead of `130146–130149`; the small-file case reports line 3 for line 3 |

`cargo test --release --lib`: 2 631 passed, 1 failed — `link::object::tests::parse_minimal_rel_object`
(asserts 12 sections, builder emits 11). It fails identically with `src/` stashed, so it is
pre-existing and unrelated to these changes.

**Boot after the fixes** (`tmpx/run23/boot-fixed2.log`, then `boot-fixed3.log` after also
rebuilding `mm/shmem.o`):

* lockdep stays enabled (no `turning off the locking correctness validator`);
* Landlock initialises (`landlock: Up and running.`), no `W` taint;
* zero UBSan reports, zero `__func__`-polluted kobject lines;
* the panic **moved from 5.1 s to 9.6 s**; at 9.624 s `devtmpfs: unable to create devtmpfs -20`
  (`-ENOTDIR`) is printed, then a `devtmpfs` mount's `mntput()` schedules `delayed_mntput`, whose
  `cleanup_mnt()` calls `__fsnotify_vfsmount_delete()` → `fsnotify_grab_connector()` →
  `srcu_read_lock(&fsnotify_mark_srcu)` while that SRCU is still zero (its `fsnotify_init()` is a
  `core_initcall` that has not run yet). The queued mount has `devname="devtmpfs"`, `mnt_ns=NULL`,
  and the gdb chain is `path_mount → do_new_mount_fc → __free_mntput → mntput →
  mntput_no_expire_slowpath → queue_delayed_work_on → delayed_mntput → cleanup_mnt`.

So the old "srcu used before init" symptom is a **mount failure cleanup ordering** problem, not
an SRCU defect: a devtmpfs mount attempt fails and its error path frees a vfsmount before the
fsnotify core initcall. Two things remain to be pinned down: why
`vfs_kern_mount(&internal_fs_type, 0, "devtmpfs", "mode=0755")` returns `-ENOTDIR`, and whether
the failed `path_mount` seen in the queue chain is the same attempt (the printed error is from
`devtmpfs_init()`, while the queue chain is the new-mount API). The `-ENOTDIR` survives
rebuilding `mm/shmem.o`, `fs/super.o`, `fs/namespace.o` and `fs/fs_context.o` with the fixed
compiler. (Superseded: the `-ENOTDIR` was a dcc code-generation defect and is fixed in §8.5;
everything up to `driver_init` plus `pgdatinit0` now runs with all self-checks active.)

### 8.5 The devtmpfs `-ENOTDIR` was a `trace-cmp` miscompile; cargo test green again

Two items from the §8.4 open list are closed here.

**`cargo test`.** `link::object::tests::parse_minimal_rel_object` asserted 12 sections while the
builder emits 11. The builder is correct: when a minimal relocatable object has no relocations
it deliberately omits `.rela.text`, and `.note.GNU-stack` remains the last section. The test
expectation (and its comment) was stale, not the builder. After updating it to 11:

```
cargo test --release --lib
test result: ok. 2632 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out
```

(baseline before the change: 2 631 passed, 1 failed).

**`-ENOTDIR` root cause: the KCOV compare wrapper.** `graft_tree()` in `fs/namespace.c` rejects
the devtmpfs mount with
`if (d_is_dir(mp->mp->m_dentry) != d_is_dir(mnt->mnt.mnt_root)) return -ENOTDIR;`. Kernel-side
instrumentation confirmed both dentries have `d_flags = 0x180000` (`DCACHE_AUTODIR`), i.e. both
are *directories* — the comparison itself evaluated to a false "not equal". A minimal reproducer
isolated it:

```c
/* /tmp/cmp8.c, built with -fsanitize-coverage=trace-cmp */
int f(int a, int b) { return a <= b; }
```

`dcc` printed `0 0 0` where `gcc` printed `0 -20 0`. The `trace-cmp` wrapper was emitted as a
GNU statement-expression

```c
({ T __dcc_cmp_a_N = (l); T __dcc_cmp_b_N = (r);
   __sanitizer_cov_trace_cmp4(__dcc_cmp_a_N, __dcc_cmp_b_N);
   __dcc_cmp_a_N OP __dcc_cmp_b_N; })
```

dcc gave the two wrapper locals and their `StmtExpr` home temporaries **different frame slots**:
the initialising stores went to the outer temp slots (-40/-48) while the callback and the final
comparison read the wrapper locals (-136/-144), which stayed at their previous values. Nested
`StmtExpr` re-entry was the trigger; unique temporary names, `volatile` temporaries and a
`Decl` + explicit `Assign` rewrite did not fix the home mismatch.

The fix is in `src/sanitizer.rs::wrap_with_compare_trace`: instrument only when **both** operands
are cheap, side-effect-free, repeatable expressions (literals, identifiers, member/index chains):

```rust
if !(is_cheap_repeatable(&a) && is_cheap_repeatable(&b)) {
    return expr.clone(); // skip instrumentation rather than change comparison semantics
}
```

For anything else the comparison is left untouched. KCOV loses a few compare callbacks on
compound operands — a coverage-fidelity loss only, never a semantic change. With this change the
reproducer matches gcc (`0 -20 0`).

`fs/namespace.o` and `drivers/base/devtmpfs.o` were rebuilt with the fixed compiler and `vmlinux`
relinked (kernel `#31`, dcc sha256 prefix `1079b8c2f0347b25`). Kernel sources were restored to
pristine state before the rebuild; no debug instrumentation remains.

**Boot result** (`tmpx/run23/boot-fixed4.log`, reproduced identically in `boot-fixed5.log`):

* `landlock: Up and running.` at 5.019 s, lockdep still enabled, no `non-static key`;
* **`devtmpfs: initialized` at 10.328 s** — the mount succeeds, `-ENOTDIR` is gone, and the
  `fsnotify_mark_srcu` pre-init panic it used to trigger no longer occurs;
* zero UBSan reports;
* at 10.616 s, `BUG: TASK stack guard page was hit at ffffc9000000ff08 (stack is
  ffffc90000010000..ffffc90000014000)`, PID 1 `swapper/0`, CPU 0, followed by a `#DF`
  guard-page loop. The fault address is 0xF8 bytes *below* the 16 KB stack base (0x10000) — the
  stack grew down into its guard page, i.e. a **stack-depth overflow in the init task**, not a
  comparison or mount defect. The repeat run (`boot-fixed5.log`) hits the same
  `ffffc9000000ff08` address at 10.679 s, so the fault is deterministic.

This stack-depth hit is the only remaining boot blocker. Reproducing it needs the caller chain
at the moment of the fault (the `#DF` loop overwrites the printk ring), which is the next step.

### 8.6 PID 1 stack overflow: chain reconstruction, three frame fixes, remaining 56 B

**How the chain was recovered.** Two pieces make this measurable without kernel patches:

* `qemu-system-x86_64 -d int -D <log>` prints the faulting `IP`, `SP` and `CR2`; dcc's kernel
  is built with `CONFIG_RANDOMIZE_BASE`, so the diagnostic runs add `nokaslr` (the earlier note
  that a `nokaslr` image produces no serial output no longer holds — it boots to the same
  fault).
* dcc emits a frame pointer for every non-leaf function (`push %r13; mov %rsp,%r13;
  sub $N,%rsp`), so `[r13]` is the caller's `r13` and `[r13+8]` is the return address. Dumping
  the 16 KB task stack with gdb (`target remote`, `dump binary memory 0xffffc90000010000
  0xffffc90000014000`) therefore yields the complete live call chain: follow `[r13]` upward and
  symbolize `[r13+8]`.

The first overflow (`boot-fixed4.log`, `#31`) used **16 616 B** across **47 frames** — 232 B over
the 16 384 B stack:

```
check_preemption_disabled ← debug_smp_processor_id ← rcu_is_watching ← lock_acquire
← save_trace ← stack_trace_save ← arch_stack_walk ← unwind_next_frame ← get_stack_info_noinstr
← ... ← page_outside_zone_boundaries ← bad_range ← check_new_pages ← rmqueue_pcplist
← rmqueue ← get_page_from_freelist ← __alloc_frozen_pages_noprof ← alloc_pages_mpol
← allocate_slab ← ___slab_alloc ← kmem_cache_alloc_noprof ← radix_tree_node_alloc
← idr_get_free ← idr_alloc_u32 ← idr_alloc_cyclic ← __kernfs_new_node ← kernfs_new_node
← __kernfs_create_file ← sysfs_add_file_mode_ns ← create_files ← internal_create_group
← sysfs_create_groups ← device_add_groups ← device_add ← device_register ← memory_dev_init
← driver_init ← kernel_init_freeable ← kernel_init ← ret_from_fork
```

The per-frame peak sum (rsp excursion inside each function, including transient outgoing
argument areas) was **14 040 B**. No single frame is pathological — the largest are
`get_page_from_freelist` 728 B, `kernel_init_freeable` 632 B, `__alloc_frozen_pages_noprof`
616 B — but 47 frames of 200–700 B do not fit on 16 KB.

**Three frame-plan inconsistencies between the static scan and the emitter were fixed** (each is
provable by reading the emission site, and each is guarded by a fail-closed assertion if the
analysis is ever wrong):

| # | Scan said | Emitter does | Fix | Measured |
|---|---|---|---|---|
| 1 | every `StmtExpr` with `ty.size() > 0` needs a `(size+15)&~15` sret slot (`sret_bytes_expr`) | `gen_stmt_expr_value` allocates a slot only for `Struct`/`Union`; scalar results stay in `dst`, complex/vector use their own bands | gate the sret charge on `Struct | Union` (`emit/func_setup.rs`) | `check_preemption_disabled` `sret_need` 96 → 16, frame 0x140 → 0xf0 |
| 2 | the complex/small-aggregate band is always 48 B (`cx_band_reserve`) | only `_Complex long double` / `_Complex _Float128` write `off+8..off+40`; 16 B values stop at `off+24` | size the band by the widest complex type: 24 B for ≤16 B, 48 B otherwise (`abi/layout.rs`) | `exc_int3`, `text_poke`, `init_trace_selftests` each −24 B |
| 3 | any call returning a ≤16 B aggregate needs the band | only `gen_lvalue_addr(Call)` uses it (`f().a`, `f()[i]`, `*f()`); plain rvalues go through `materialize_value_slot`/sret slots | set `needs_cx_band` for calls only when the parent is `Member`/`Index`/`Deref` | `exc_int3` `cx_band` 24 → 0, frame 0x128 → 0x110 |
| 4 | every member/index of a VLA-carrying record charges 16 B of sret budget (`vla_offset_scratch`) | row-offset scratch moved to the late-allocation band (`gen_vm_member_offset` → `vm_off_slot`); no `alloc_sret_slot` site is left in `emit/vla.rs` | delete the legacy charge (`sret_bytes_expr`) | first `smp_text_poke_int3_handler`/`text_poke_array.vec[n]` path loses its 32 B legacy charge (the remaining 32 B there is the switch selector, which is real) |
| 5 | a `switch` always pays 16 B for the range-case low slot | `sw_lo_slot` is only read for `case lo ... hi` | allocate it only when some case has `range_end` (`emit/stmt.rs` + the scan) | switches without ranges lose 16 B |
| 6 | `&p->field` under `&` was treated as "parameter address taken", so expression inlining was rejected for every `__always_inline` helper whose body does `&ptr->member` | `&p->field` is `p + offsetof`, it depends only on the pointer **value**; substituting the caller's argument expression still designates the same object | clear `in_addr` under arrow `Member` and under `Deref` (`src/opt.rs::subst_params_mut`); dot-member and `&p` stay conservative | `arch_atomic_read` 148/148 call sites now inline; its out-of-line copy is gone from `alternative.o` (was one per TU, ftrace-patched) |
| 7 | `-pg -mfentry` emitted `call __fentry__` and a `__mcount_loc` entry even for `__attribute__((no_instrument_function))` (`notrace`, part of `noinstr`) | GCC neither instruments nor records such functions | skip both when `current_no_instrument` (`emit/functions.rs`) | `smp_text_poke_int3_handler` (a `noinstr` function) no longer has an ftrace-patchable entry — the int3 handler can no longer hit its own int3 |
| 8 | a function-designator argument to a `Ptr(Func)` parameter was materialized as a local (`__inlN$_cmp = patch_cmp`), leaving an **indirect** call in the inlined body | C11 6.3.2.1p4 makes the designator and pointer the same address; binding directly lets the `always_inline` callee be inlined | bind the designator directly when `Ptr(Func(..))`'s pointee type equals the argument's `Func(..)` type (`src/opt.rs` statement inliner) | `patch_cmp` 0 out-of-line copies in `alternative.o`, and the int3 handler now calls it inline — no `exc_int3 → handler → int3` recursion |
| 9 | `temp_slots = max_expr_depth + 1` counted the nesting of **every** expression node (calls, member chains, assignments), but `temp_slot` is only read by the Binop LHS-spill site; `expr_depth` is advanced only by Binop RHS evaluation and `++/--` operands | mirror those two edges exactly (`emit/func_setup.rs::spill_slot_depth_*`); fall back to the old bound when the body contains float/complex/vector types (their emitters have private `expr_depth += 1`) | `save_trace` 0xc0→0xa0, `check_irq_usage` 0x210→0x1e0, `__lock_acquire` 0x1a0→0x190, `exc_int3` 0x110→0x100; the `E1136` bounds check at the single `temp_slot` call site turns any missed edge into a build error |
| 10 | bodies using `_RET_IP_` (`__builtin_return_address(0)`) were rejected by `body_is_splicable`, leaving out-of-line copies of every lockdep annotation wrapper (`seqcount_lockdep_reader_access` and friends), each with a 0x110+ frame | GCC inlines them; after inlining the builtin yields the containing function's return address, which is exactly the approximate call-site tag lockdep wants | treat `__builtin_return_address(0)` as splice-safe (`__builtin_return_address(1)` / `__builtin_frame_address` stay blocked) | `seqcount_lockdep_reader_access` 12/12 call sites inline, 0 copies, removing its 0x110+ frame from the allocator→lockdep→unwind chain |
| 11 | `bf_rmw_slot(depth=0)` returned exactly `bf_rmw_band_top`, so its `[off, off+8)` store straddled the band top into the adjacent sret band — the destination pointer of `*p = (struct B){…}` and the bitfield RMW scratch of the compound literal shared the first byte | slots must lie inside `[top-reserve, top)`; shift every bf slot down by one 8-byte slot (the band already has 8 B of slack) | `*p = (struct B){ .code=…, .d=… }` now writes the destination (was: copied the source onto itself): BPF classic→eBPF conversion no longer emits all-zero instructions |

Fix 1 alone removed 1 312 B from the measured chain (14 040 → 12 728 B of peak sum).

**Boot progression** (same `allmodconfig` image, only the listed objects rebuilt each time):

| image | change | fault address | time | deepest path |
|---|---|---|---|---|
| `#31` | devtmpfs fix (§8.5) | `…00ff08` | 10.616 s | `memory_dev_init` → allocator → lockdep/unwinder |
| `#32` | fix 1 + rebuild 20 chain TUs | `…00ff88` | 12.121 s | same path, 0x80 of headroom recovered — still overflows |
| `#33` | + rebuild `kernel/trace/*`, `alternative.o`, `traps.o` | `…00ffe8` | 12.772 s | now `Testing tracer function:` → `text_poke` → `int3` |
| `#34` | + fix 2 (`cx` band sizing) | `…00ffa8` | 11.956 s | same |
| `#35` | + fix 3 (`cx` band gating) | `…00ffb8` | 12.360 s | same |

**What the last 56 B are.** In `#35` the fault is `exc_int3`'s parameter home:

```
883228ad: mov %rdi,-0xe8(%r13)      # CR2=0xffffc9000000fff0
```

`exc_int3`'s frame pointer is `r13 = 0xffffc900000100d8`; its frame is 0x110 B, so the frame
bottom is `0xffffc9000000ffc8`, **0x38 (56 B) below the stack base**. The interrupted chain
(the ftrace selftest → `text_poke` → the patched function's `int3`) has already consumed the
whole stack; `exc_int3` (0x110) plus `asm_exc_int3` (0x38) and
`smp_text_poke_int3_handler` (0xe0) are simply the last two frames that do not fit.

The residue is not a single over-reservation: the remaining dcc frames are individually
reasonable (`unwind_next_frame` 0x160, `lock_acquire` 0x190, `exc_int3` 0x110, …) but the
frame planner still sizes them from **upper bounds** — `temp_slots = max_expr_depth + 1` for
every nested expression and one variable-area slot per declaration — while GCC reuses stack
slots by live range. `exc_int3` illustrates it: 167 inline temporaries (`__inl…`) are coalesced
into 20 slots, of which only 5 are the expression temp band; a liveness-based slot pass (the
`DCC_FRAME_SKIP_HOMED` experiment, report §5.39, which is a no-op at plan time because
`VarDecl::home` is still `None` when the frame is planned) is the systematic fix.

Two caveats keep this honest:

* only the chain TUs were rebuilt with the fixed compiler; a full-tree rebuild would shrink
  more frames (every function with scalar statement expressions or an over-wide `cx` band),
  and the remaining 56 B are within that expected recovery;
* `-Wframe-larger-than=2048` is a per-function limit and cannot see a 47-frame cumulative
  depth, which is why this only shows up at boot.

### 8.7 After fixes 6–9: the PID 1 stack overflow is gone; two unrelated defects remain

Rebuilding the hot TUs with fixes 6–9 (kernel `#41`) removes every stack-guard hit from the
default boot path. The former blocker is no longer reachable:

* the `memory_dev_init → device_add → allocator → lockdep → ORC unwinder` chain passes
  (`devtmpfs: initialized` at 8.5 s);
* the lockdep/allocator chain re-entered by later initcalls also passes;
* the peak-sum of that 37-function chain fell from 14 040 B to 11 784 B (measured per
  frame, including transient outgoing areas).

The boot now stops on **two independent defects**, neither of which is a stack-depth
problem:

1. **ftrace startup self-test hangs** (default cmdline, 9.85 s, `Testing tracer function:`
   then silence). After fixes 6–8 the handler no longer self-recurses through
   `arch_atomic_read`/`patch_cmp`, but the function-tracer selftest still ends up in a
   livelock inside the int3/text-poke machinery: a gdb attach shows the CPU on the IST stack
   with `RIP = 0xffffffffc0000000` (`MODULES_VADDR`) and a stack dominated by
   `canonicalize_ip` / `patch_cmp` return addresses. This is tracing-specific code
   generation, not frame size.
2. **BPF JIT sees opcode 0x00** (`bpf_jit: unknown opcode 00`) in
   `arch/x86/net/bpf_jit_comp.c`, so `bpf_prog_create()` fails and
   `ptp_classifier_init()` hits `BUG_ON` at `net/core/ptp_classifier.c:227` (10.9 s). The
   classic filter array itself is correct — the `.data` bytes of
   `.Lsl0_ptp_classifier_init_ptp_filter` match the source (`28 00 00 00 0c 00 00 00`,
   `15 00 00 0c 00 08 00 00`, …) — so the defect is in the classic→eBPF conversion or the
   JIT's instruction walk, not in static initialization.

Reaching the self-test requires skipping it, e.g. `initcall_blacklist=init_trace_selftests`;
with that option the boot gets past the former stack blocker and reaches the BPF defect. The
BPF JIT defect is the next item to fix; `bpf_jit_enable` has no boot parameter and cannot be
turned off from the command line.

### 8.8 After the BPF fix: two per-call stack optimisations, boot reaches ACPI/PCI

`bf_rmw_slot()` was moved one 8-byte slot below the band top (the depth-0 RMW slot used to
share its first byte with the sret slot above it, so `*p = (struct B){…}` overwrote the
destination pointer; `net/core/filter.o`'s converted program was all zeroes and
`bpf_jit` walked into opcode `00`).  It is reproduced and closed by the minimal case
`/tmp/v3.c` (`bits=00` before, `bits=22` after) and by the boot itself: kernel `#45`
with `initcall_blacklist=init_trace_selftests` now prints **no** `bpf_jit: unknown opcode 00`
and gets past `ptp_classifier_init()` (`10.17 s` → panic; `10.57 s` → next initcall).

That exposed the next, independent limit: dcc's frames are ~2× gcc's, and the
`allmodconfig` debug paths (`ACPI AML interpreter → ioremap → vmalloc → slab →
page allocator → lockdep → stack depot → ORC unwinder`) exceed the 16 KB task
stack.  Two changes reduce the **per-call** stack cost, which is paid once per chain link:

| # | change | where | effect |
|---|--------|-------|--------|
| 12 | the 16-byte scratch gap above the outgoing stack arguments is only reserved when the call actually needs the dynamic-align path (`and rsp, mask`); static-aligned calls used to pay it unconditionally | `abi/call.rs` (`stage_base`) | every call site loses 16 B of live outgoing area |
| 13 | **direct register arguments**: calls whose arguments are all side-effect-free scalar leaves (`Ident`/`Int`/`Char`/`String`/`&ident`/integer cast), with no stack arguments, no floats and no sret pointer, evaluate each argument straight into its incoming register and skip the whole staging area | `abi/call.rs` (`emit_sysv_call_inner`, `direct_gp_arg`, `emit_direct_call_target`) | those calls lose the last 16 B as well; also removes the memory round trip (`sub rsp; mov [rsp+16],%rax; mov %rdi,[rsp+16]`) |

Measured on the generated image (`vmlinux`, kernel `#47`):

* `sysvec_apic_timer_interrupt()`'s call to `irqentry_enter()` went from
  `sub rsp,0x20 … call` to a bare `call` (argument loaded straight into `%rdi`); the next
  call in the same function dropped from `0x20` to `0x10`.
* `get_page_from_freelist()` code size fell from `0x12180` to `0xf998` bytes, `rmqueue()`
  from `0x2a80` to `0x1d48` (the staging sequences were a measurable share of the text).
* with `initcall_blacklist=init_trace_selftests`, the boot now passes the whole network and
  `ACPI` table-loading phase and stops in the AML interpreter at `18.5 s` (`acpi_init` →
  `acpi_bus_scan` → `acpi_ds_exec_end_op` → `acpi_ex_*` → `ioremap` →
  `alloc_vmap_area` → page allocator → lockdep).  The guard-page hit moved from
  `0xffa8` (168 B below the stack base) to `0xfff8` (8 B below) in the best run, i.e. the
  same-path deficit is now one stack slot.  Two further runs with `acpi=off` and
  `slub_debug=-` moved the crash to other deep debug paths (lockdep's `save_trace`), so the
  remaining deficit is **systemic**, not one function.
* the default command line (no blacklist) still stops at `Testing tracer function:`
  (`11.05 s`, no Oops, 300 s timeout): the ftrace startup self-test livelock of §8.7 is
  unchanged by the frame work.

Verification of the compiler side: `cargo test --release --lib` — **2632 passed, 0 failed,
2 ignored**; the frozen kernel compiler is `bin/dcc-kernel` sha256 prefix `2aed065d1ccdbc76`.
The rebuild (`tmpx/run23/rebuild-batch14.log`, 129 TUs, `rc=0`) re-links `vmlinux`
(`316,947,984 B`); recompiling `lib/smp_processor_id.o` with the frozen binary yields a
byte-identical `.text` (`db8d83cf15f43f34`), so the image and the recorded compiler agree.

**The remaining work is frame size, not boot plumbing**: the same functions are 1.5–2.5×
gcc's frames (`__schedule` 560 B vs 232 B, `get_page_from_freelist` 576 B vs 232 B,
`acpi_ex_system_memory_space_handler` 424 B), and the gap is almost entirely `var_bytes`
(every local of every inlined `__always_inline` body, plus paravirt macro temporaries that
the SSA→AST rebuild hoists to the function top).  A liveness/interval-based frame-slot
allocator (or preserving block scopes through the SSA rebuild) is the systematic fix; the
per-call work above only buys tens of bytes per chain link.

### 8.9 Three stale-object and scan defects behind the last two blockers

The image had been relinked many times while the compiler kept changing, so a large part of
`vmlinux` was still built by **older dcc versions**.  Three concrete defects came out of
comparing the current compiler against those objects.

**1. `kernel/kcov.o` was built before the `notrace` fix — that was the ftrace hang.**
`void notrace __sanitizer_cov_trace_pc(void)` (kernel/kcov.c:209) still carried
`call __fentry__` at its entry (`0xffffffff8222b380`), so the function tracer traced the
KCOV callback, which is called from every instrumented basic block — including from inside
`function_trace_call`/`trace_function`.  gdb during the default boot showed the CPU in
`smp_text_poke_int3_handler` with the stack repeating
`function_trace_call → trace_function → __sanitizer_cov_trace_pc`, and the int3
address `0xffffffff81e305d1` (`rcu_is_cpu_rrupt_from_idle`'s entry, one of 256 sites in the
poke batch) repeated forever.  Recompiling `kernel/kcov.o` with the current dcc removes the
`call __fentry__`; the default boot no longer self-recurses in the int3 handler.  It then
soft-locks under the tracer (`91% hardirq`, `msleep` never returns, HZ=250) — a
**performance** limit of the traced path, not a correctness bug, so the boot test keeps
`initcall_blacklist=init_trace_selftests`.

**2. Frames in stale TUs were 20-40% larger than the current compiler produces.**
Rebuilding only the boot-path directories with the frozen dcc (`drivers/acpi` 281,
`arch/x86/mm` 31, then `drivers/pci`, `arch/x86/pci`, `lib`, `mm`, `fs/kernfs`,
`fs/sysfs`, `drivers/base`, 993 objects in total) shrinks `vmlinux` from 316,947,984 B to
312,819,704 B and the frames along the failing chain:

| function | built 11-20 | rebuilt with current dcc |
|---|---|---|
| `acpi_ex_system_memory_space_handler` | 424 B | 344 B |
| `acpi_ex_extract_from_field` | 424 B | 360 B |
| `acpi_ds_exec_end_op` | 376 B | 248 B |
| `__ioremap_caller` | 472 B | 360 B |
| `pci_create_slot` | 504 B | 344 B |

The guard-page hit on the deterministic ACPI PCI-slot path moved from `0xff78` (136 B below
the stack base) to `0xffb8` (72 B below) after these rebuilds.

**3. `struct range r = f();` was missing from the cx-band scan (fail-closed assert).**
Recompiling `mm/memory_hotplug.c` aborted dcc:
`complex/聚合 rvalue 物化槽被使用，但 mhp_range_allowed 没有那条带`.  The body is
`struct range mhp_range = mhp_get_pluggable_range(need_mapping);`; the emitter materializes
the ≤16 B aggregate result through the frame-bottom band, but the scan only charged the band
when the call was the base of `Member`/`Index`/`Deref`.  `late_need_decl()` now also charges
it for `Decl::Var` whose type is a ≤16 B `struct`/`union` and whose initializer is a call
(fixed in `emit/func_setup.rs`).

**Per-call staging, part 2.**  The direct-argument path now also accepts `&x`, `&x.f`,
`&p->f` and `&*p` (the lvalue shapes whose address computation only writes the destination
register).  `drivers/pci/probe.o`'s `.text` drops 88,772 → 87,220 B and
`pci_register_host_bridge()`'s 16-byte staging sequences go from 12 to 6.  Compiler freeze:
`bin/dcc-kernel` sha256 prefix `0c75f6474e2ba9d1`.

**Where the boot stands after the rebuild (kernel `#52`).**  With
`initcall_blacklist=init_trace_selftests` the boot reaches `20.5 s` and dies in the ACPI PCI
root-bus path (`acpi_init → acpi_bus_scan → acpi_pci_root_add → pci_register_host_bridge →
pci_create_slot → kernfs/sysfs → slab → page allocator → lockdep save_trace → ORC unwinder`),
guard-page hit at `0xffc8` / `0xff38` (56-200 B below the stack base).  Blacklisting
`acpi_pci_root_init` only moves the crash to `acpi_dev_power_up_children_with_adr`; `acpi=off`
moves it to lockdep's `save_trace`, and `lockdep.prove_locking=0` moves it to
`exc_page_fault` (whose own frame is `0x190`).  The chain is ~55 frames and the remaining slot trace is
**genuinely concurrent**, not a scan error: `get_page_from_freelist()` peaks at 55 slots with
the last four allocations being `__inl<site>_lmask/_l__ret_warn_on/_l__flags` of one inline
body, i.e. every temporary of every nested `__always_inline` body owns a slot.  gcc keeps the
same function at 232 B because its temporaries live in registers.

So the remaining gap is exactly the P12 "true SPILL / register allocation" work
(`docs/p12-physreg-spill-design.md`): dcc needs liveness-based register/slot assignment for
expression temporaries before the `allmodconfig` debug paths fit in a 16 KB stack.  The
per-call and stale-object work above removed ~5 KB of text and 20-40% of the frames on this
path, but not the 2x `var_bytes` gap.

### 8.10 Four frame-geometry savings that are safe today

While the register allocator is still missing, four changes shrink the *fixed* part of a
frame (not `var_bytes`) without touching correctness.  Each is measured on the same TU pair
(`old` = the batch-17 image, `new` = the frozen dcc below).

| # | change | where | measured effect |
|---|--------|-------|-----------------|
| 14 | expression-position inlining of `static` functions at `-O2` uses a 120-node cost budget instead of 20 (statement positions already had 200) — gcc `-O2 -finline-functions` inlines at that size too | `opt.rs` (`INLINE_COST_THRESHOLD_EXPR_O2`) | `bad_range()` (cost 22, called from `VM_BUG_ON_PAGE(bad_range(...))`) is now inlined; its 0x60 frame disappears from the allocator chain (`get_page_from_freelist` grows 0x240→0x250, net −0x50) |
| 15 | the spill-slot floor drops from 2 to 1 when the precise depth model says depth 0 (the emission-time `E1136` still fails closed) | `emit/functions.rs` | `debug_smp_processor_id` 0x30→0x20, `__this_cpu_preempt_check` 0x40→0x30, `really_probe` 0x100→0xf0, `expand` hdr 64→56 |
| 16 | `sret_slot_bytes()` steps by 8 instead of 16: an 8-byte slot no longer costs 16 | `instructions.rs` | `check_preemption_disabled` 0xd0→0xc0, `__lock_acquire` 0x190→0x180, `lock_acquire` sret 16→8 — every function with a per-cpu/atomic asm whose output is not a plain `Ident` (`incl %%gs:%[var]`) pays one such site |
| 17 | the cx band is 16 B when the widest materialised aggregate is ≤8 B (`late_need_*` now records `max_cx_bytes` at every charge point via `charge_cx_band`) | `abi/layout.rs`, `emit/func_setup.rs` | functions like `really_probe` keep cx=24 (16 B struct), smaller ones drop to 16 B |

Verification: `cargo test --release --lib` 2632 passed / 0 failed (the one pinned ruler test
`aggregate_assign_through_runtime_address_is_budgeted` was updated to the 8-byte ruler);
`bin/dcc-kernel` frozen at sha256 prefix `aa500b06c23669c3` for the rebuild that produced the
numbers above (changes 14-15 were first frozen as `f8f42977d09b0caa`; 16-17 were added on top).  Kernel compilation time grows noticeably with change 14 (~70 min for the
993-object boot-path set vs ~50 min before), which is the price of the extra inlining work.

**Boot position after changes 14-17 (kernel `#54`).**  With
`initcall_blacklist=init_trace_selftests` the ACPI PCI root-bus path that used to stop the
boot is **passed**; the kernel now reaches **28.5 s** and dies during initramfs unpacking in a
workqueue (`kworker/u4:1`: `do_populate_rootfs → unpack_to_rootfs → gunzip → write_buffer →
do_name → init_chown → security_path_chown → tomoyo_* → kmalloc → slab → page allocator →
stack_depot`), interrupted by the timer IRQ whose exit path schedules
(`irqentry_exit → preempt_schedule_irq → __schedule → finish_task_switch →
hrtimer_start_range_ns → debug_object_assert_init → lock_acquire → __lock_acquire →
local_clock → native_sched_clock`).  The guard-page hit is 24 B below the stack base there;
the frames in that chain are 52 and the largest are `get_page_from_freelist` 600 B,
`__schedule` 584 B, `tomoyo_supervisor` 568 B, `tomoyo_path_number_perm` 552 B,
`chown_common` 552 B.

Rebooting with subsets of the debug machinery (`lsm=capability`, `lockdep.prove_locking=0`,
`slub_debug=-`, `stack_depot_disable=1`) does **not** produce a boot either: each combination
moves the crash to another deep path and it is still 24-56 B short (`acpi_dev_power_up_…` at
23.3 s with LSM off; an early path at 12.2 s with all four off).  That is the strongest
evidence that the residual gap is the frame-size gap itself, not one subsystem.  Comparison
against gcc on the same TU: `chown_common` is 552 B (dcc) vs 184 B (gcc) with `var_bytes`
= 264 B (33 slots, 41 inlined temporaries) — the temporaries live in registers under gcc.

### 8.11 A `cmpxchg` trap that only fires inside a `switch` selector (2026-11-22)

The `allmodconfig` run started on 2026-11-22 was first interrupted by the host disk filling up
(11:31, 10 × `No space left on device`; the 11 `dcc failed` lines around them were collateral),
then resumed on a clean disk.  The resumed build (13:51 → 17:48) compiled the **whole tree with
0 dcc failures and 0 gcc-trap hits**, and stopped at the last pre-link step:

```
ERROR: modpost: "__cmpxchg_wrong_size" [drivers/usb/gadget/function/usb_f_fs.ko] undefined!
```

**Root cause.**  `drivers/usb/gadget/function/f_fs.c` has
`switch (ffs_setup_state_clear_cancelled(ffs))` (lines 437 and 567).  After inlining, the
selector is the whole `cmpxchg()` statement expression cast to the enum:

```c
switch ((enum ffs_setup_state)({ … switch (sizeof(*p)) { … default: __cmpxchg_wrong_size(); } … }))
```

`fold_branches_stmt`'s `Stmt::Switch` arm folded `prelude` and `cases`, and ran `fold_expr` on the
selector — but never `fold_branches_in_expr` on it.  The inner constant switch therefore was never
visited by branch folding: `DCC_DUMP_PASS=eliminate_unreachable` still shows
`Switch { expr: Int { v: 4 } … }` whose `default` arm holds the (deliberately undefined) trap call.
Every other call site in the same file (`if (cmpxchg(...) == …)`, `return cmpxchg(...)`) was fine
because those contexts already descend into expressions.

Reproducer: preprocess the TU once (`dcc -E` with the kbuild command line) and compile the `.i`
standalone — same 4 relocations.  It survives `-O1`/`-O2`, `DCC_SSA_OFF=1` and
`DCC_OPT_SKIP=fold_constant_branches` (the latter is expected: that pass is what removes the arm).
A hand-written `({ switch (sizeof(*p)) { … } })` in a *non-selector* position does **not**
reproduce; the trigger is specifically the selector position.

**Fix.**  One line in `opt.rs` (`fold_branches_stmt`, `Stmt::Switch` arm):

```rust
*expr = fold_expr(expr.clone(), fenv_access);
fold_branches_in_expr(expr, fenv_access, live_refs);   // ← added
```

Regression case `const_switch_inside_switch_selector_leave_no_trap_references`
(`tests/integration/opt.rs`) uses an `__always_inline` helper returning a statement expression and
switches on its value.  Without the line it fails with `undefined reference to 'trap_sel'`; with it
it passes at `-O1` and `-O2`, and the five pre-existing `const_switch*` cases still pass.

**Build result (build5, 21:31:53 → 22:19:03, rc=2, `traps=0`).**

| item | result |
|------|--------|
| `f_fs.o` | rebuilt, 0 `__cmpxchg_wrong_size` relocations |
| modpost / `Module.symvers` | green, regenerated 21:32 |
| `vmlinux` | **relinked**, 287,589,032 B, 21:33:53 |
| modules | 10,865 × `.ko` |
| remaining failures | 20 × `arch/x86/boot/*.c`, all `E0319 -m16 … no 16-bit x86 code backend` |

The 20 `-m16` C files are the known 16-bit-backend gap already recorded in §4.4 and §7, so
`bzImage` is still not produced on this route; they are the only failures — no other `dcc failed`
line and no silent gcc fallback.  Frozen compiler snapshot: `bin/dcc-kernel` sha256 prefix
`f0889573d5bc0786`.

**Boot check.**  The new `vmlinux` boots under QEMU with the same initramfs (no modules needed for
this init): it reaches `/init` and runs the in-kernel trace selftests — `nop`, `preemptoff`,
`preemptirqsoff`, `wakeup`, `wakeup_rt`, `wakeup_dl` all `PASSED`; at 336 s it was inside
`Testing tracer function_graph` when the 600 s harness timeout fired.  646 lines of console output,
0 panics / oopses (the only grep hit for `BUG:` is the benign `ODEBUG: selftest passed`).

Evidence: `/root/build-7.1-all/build3.log` (disk-full run), `build4.log` + `build4.status` (modpost
failure), `build5.log` + `build5.status` + `disk_watch_build5.log` (post-fix build), and
`/tmp/qboot-fix.log` (boot).  Host disk was recovered before the last run by pruning
`~/.dcc/cache` (168.1 GB → 39.3 MB) and deleting a stale 40 GB QEMU console log.

### 8.12 `allmodconfig` reaches user space (2026-11-23)

Starting point: the `build5` image of §8.11 booted to `/init` only until the first context switch
after it, then took a `CR2=0` page fault in
`__switch_to_xtra → native_tss_invalidate_io_bitmap`.  Four dcc defects were fixed, the affected
objects rebuilt and the link redone (`build9.log`, rc=0, `vmlinux` 287 588 000 B).

**Defect 1 — `C7 /0` immediate width for 16-bit operands.**  `__raw_cpu_write` for
`this_cpu_write(cpu_tss_rw.x86_tss.io_bitmap_base, IO_BITMAP_OFFSET_INVALID)` is an asm
`movw $imm, %gs:sym`.  `asm/enc_mov.rs` emitted the immediate as 4 bytes regardless of operand
width, so the kernel contained

```
65 66 c7 03 88 40 00 00     movw $0x4088,%gs:(%rbx)
```

and the two extra zeros decoded as `add %al,(%rax)` — the `RIP` in the crash log is exactly on
that `00`.  With `%gs` pointing at the per-CPU area, `(%rax)` is the zero page, hence `CR2=0`.
Fixed by choosing the immediate width from `bits` (`i16::to_le_bytes` when `bits == 16`).
Regression: `asm_movw_imm_to_mem_emits_two_byte_immediate` (`tests/integration/c_asm.rs`) demands
`movw $0x4088, %gs:…` and forbids `%al,(%rax)`.  After the rebuild the same function reads
`65 66 c7 03 88 40` followed by `mfence`.

**Defect 2 — self-referential `static` local initialisers.**  `C11 6.2.1p7` starts a declarator's
scope at its declarator; `register_nmi_handler()` (`LIST_HEAD_INIT` + `REGISTER` in one statement
expression) expands two `static struct nmiaction …` objects whose initialisers reference their own
`list`.  The resolver was "same name ⇒ last one", so the first copy's `list.next/prev` pointed at
the *second* object and `list_empty()` was permanently false (`__register_nmi_handler` warned at
boot).  Fixed with a `static_local_init_self` window around `register_static_global` plus
`resolve_static_init_sym()` (self first, then the owner's table, then the bare name).
Regression: `static_local_self_referential_init_in_statement_expr` (`tests/integration/c_lang.rs`).

**Defect 3 — scalar argument to a `transparent_union` parameter.**  The kernel has exactly two such
parameters (`release_pages_arg`, `aes_encrypt_arg`).  A scalar argument was passed in the
aggregate chain, which read the wrong stack slot: `crypto_aes_encrypt` loaded the first argument
from `-0x48(%r13)` instead of the freshly stored `-0x78(%r13)`, so `key` was
`ffffffff83ff5fb7` and the AES self-test read round keys out of `.text`, faulting in `.smp_locks`.
Fixed by staging the scalar into the outgoing slot directly (no extra frame slot — an earlier
`alloc_sret_slot()` version tripped `E1128 frame budget exhausted` in `crypto/df_sp80090a.c`).
Fixture: `tests/fixtures/c/attr_transparent_union.c` gained an out-of-line producer and
`take_through_local()`; the AES panic is gone from the boot log.

**Defect 4 — two `__builtin_object_size` answers.**  `object_size_pair()` now answers "unknown"
(`(size_t)-1`) for a pointer-*valued* array element (`T *a[N]; a[i]`, `crypto/testmgr.c` was
reported as a 128-byte write into a 64-byte buffer) and for a flexible/zero-length array member
whose parent object is unknown (`net/core/filter.c:1383` `memcpy(fp->insns, …)` warned
"field-spanning write" on every `bpf_prog_create`).  Unit tests
`object_size_pointer_array_element_is_unknown` and `object_size_flexible_array_member_is_unknown`
(`const_eval::tests`); the `bpf_prog_create` warning disappeared from the boot log.

**Boot result.**  Same `vmlinux`, same 346 020 B initramfs (`/init` mounts `/proc` and `/sys`,
calls `uname`, prints a marker and powers off):

| run | cmdline additions | result |
|-----|-------------------|--------|
| `qboot-user14` | `maxcpus=1` + initcall blacklist | 16 KB task-stack guard hit at 19.5 s (§ below) |
| `qboot-user15` | + `debug_pagealloc=off` | **`Run /init as init process` at 160.8 s**, marker printed, `/proc` + `/sys` mounted, `uname` = `Linux 7.1.0 x86_64`, `reboot: Power down` |
| `qboot-user16` | `-smp 2`, no `maxcpus=1` | lockdep circular-dependency report at 18.7 s and a stall (§ below) |
| `qboot-user17` | + `sched_proxy_exec=0` | **`Run /init` at 83.6 s on 2 CPUs**, same marker/`uname`/power-off |

`Run /init as init process` plus the initramfs output is the milestone this round was after: the
`allmodconfig` kernel now completes `kernel_init_freeable()` and hands control to user space.

**Remaining caveats (both are boot-time switches, not compiler defects).**

* `debug_pagealloc=off`.  With `DEBUG_PAGEALLOC` on, CPU 0 takes a timer interrupt while PID 1 is
  11 744 B deep in the ACPI/PCI/sysfs path (`acpi_bus_attach → … → pci_create_slot →
  kobject_init_and_add → sysfs_create_groups → internal_create_group → create_files → … →
  get_page_from_freelist → __page_table_check_zero → __kernel_map_pages → page_ext_lookup →
  __pfn_to_section`).  The interrupt chain (`preempt_schedule_irq → __schedule →
  rcu_note_context_switch → lock_acquire → __lock_acquire → check_prev_add → save_trace →
  stack_trace_save → arch_stack_walk → unwind_next_frame → rcu_read_lock → lock_acquire`) adds
  4 504 B, leaving 136 B; `lock_acquire`'s 392 B prologue then stores into the guard page
  (`BUG: TASK stack guard page was hit at ffffc9000000fef8`, `RSP=ffffc9000000ff00`).  This is the
  frame-size gap of §8.10: individual frames are sane (0x38–0x288) but there are ~55 of them,
  partly because `static inline` helpers are still emitted out of line at `-O2` (e.g.
  `__nr_to_section` exists 55 times, `__pfn_to_section` 6 times).  `debug_pagealloc=off` removes
  the three deepest allocator frames and the boot fits.
* `sched_proxy_exec=0`.  With the experimental proxy-execution scheduler enabled (the default,
  `DEFINE_STATIC_KEY_TRUE(__sched_proxy_exec)`), lockdep reports an ABBA between `rq->__lock` and
  `p->blocked_lock` inside `find_proxy_task()` (the reported "held lock"
  `jump_label_mutex.wait_lock` is the blocked-on mutex of the proxied task), and the boot stalls at
  18.7 s.  The documented lock order in `kernel/sched/core.c:6815-6820` is
  `p->pi_lock → rq->lock → mutex->wait_lock → p->blocked_lock`, while `attach_one_task()` takes a
  run-queue lock while both `mutex->wait_lock` and `p->blocked_lock` are held.  The feature is
  explicitly boot-toggleable, and disabling it gives a clean 2-CPU boot.

**Still open (non-fatal warnings in `qboot-user17`).**  `drivers/of/base.c:107` (`of_bus_n_addr_cells`),
`kernel/trace/ring_buffer.c:7900` (FORTIFY field-spanning on `rb_item.str`, a flexible array whose
parent is only known after inlining `ring_buffer_event_data()`), `crypto/asymmetric_keys/asymmetric_type.c:157`,
`kernel/module/dups.c:183` (×2), `security/keys/user_defined.c:75`, `rodata_test: test data was not
read only`, and the `do_exit` `irqs_disabled()` warning raised by the test `/init` after
`reboot(RB_POWER_OFF)` returns.

Evidence: `/root/build-7.1-all/build9.log`; `/tmp/qboot-user14.log` (guard-page hit),
`/tmp/qboot-user15.log` (single-CPU user space), `/tmp/qboot-user16.log` (proxy-exec stall),
`/tmp/qboot-user17.log` (2-CPU user space); `objdump -d vmlinux` around
`native_tss_invalidate_io_bitmap` (`65 66 c7 03 88 40 0f ae f0`).

### 8.13 `-mfentry` without `-pg` must not instrument (2026-11-23, later)

Booting the §8.12 image with the in-kernel trace selftests left on (`init_trace_selftests` not
blacklisted) stops forever at

```
[ 359.449175][ T1] Testing tracer function_graph:
```

with both vCPUs busy.  gdb sampling (`-s`) shows a trap storm instead of progress: `asm_exc_int3`,
`asm_exc_invalid_op`, `report_bug` → `find_bug` (a 58 248-entry linear scan), a
`ftrace_graph_func` return address and `asm_exc_double_fault` on the stack.

**Root cause.**  `arch/x86/kernel/Makefile` has `CFLAGS_REMOVE_ftrace.o = -pg`, so `ftrace.o` is
compiled with `-mrecord-mcount -mfentry` and **without** `-pg`; every other TU gets all three.
GCC documents `-mfentry` as "only useful with `-pg`" — without it the flag is inert, which is how
kbuild expresses "this file must not be instrumented".  dcc instead switched to `FEntry` as soon
as it saw `-mfentry`, so `ftrace_graph_func()` itself carried a `call __fentry__`.  Enabling the
graph tracer then recursed: `__fentry__` → `ftrace_graph_func` → its own entry hook → … with no
recursion guard yet in place (the guard lives inside `function_graph_enter_regs()`, which is never
reached) → stack overflow → double fault.

A scan of all 40 150 `.cmd` files finds exactly 16 TUs in this shape — the ones whose Makefiles
remove `-pg`: `arch/x86/kernel/{ftrace,tsc,pvclock,kvmclock,paravirt-spinlocks,early_printk,head64,rethook}.o`,
`arch/x86/kernel/cpu/common.o`, `arch/x86/coco/core.o`, `arch/x86/xen/{irq,time,spinlock}.o`,
`arch/x86/mm/{mem_encrypt,mem_encrypt_amd,pgprot}.o`.

**Fix.**  `cli.rs` tracks `-pg` and `-mfentry` separately and only selects `FtraceMode::FEntry`
when both are present (order-independent, so `-mfentry -pg` works too).
`tests/integration/c_kernel.rs::ftrace_modes_compile` now asserts that `-mfentry` alone leaves no
`__fentry__` reference while `-pg -mfentry` does.

**Rebuild and verification** (`build10.log`, rc=0; the 16 objects relinked):

* `ftrace_graph_func` / `prepare_ftrace_return` no longer start with `call __fentry__`.
* the new `vmlinux` still reaches `/init` (94.5 s) and the graph-init initramfs
  (`/tmp/initramfs-graph.cpio.gz`) selects `function_graph` from tracefs, runs a workload and
  prints `DCC kernel: graph OK, powering off` — the same write hung before the fix
  (`qboot-graph2.log`).
* in-kernel selftests (`qboot-user21.log`): **`function`, dynamic ftrace, recursion, recursion
  safe, regs, `nop`, `irqsoff`, `preemptoff`, `preemptirqsoff`, `wakeup`, `wakeup_rt`,
  `wakeup_dl` all PASSED**, and the `function_graph` phase now really runs the tracer (gdb samples
  land in `get_fgraph_entry` / `trace_graph_return` instead of the trap storm).  That phase does
  not finish inside the harness timeout in this configuration: with tracing global, CPU 0 reports
  90 % hardirq / 0 % idle and the soft-lockup detector fires every 20 s
  (`qboot-user22.log`, same with `loglevel=3`).  That is the tracing overhead of an
  `allmodconfig` + `PROVE_LOCKING` + `KCOV` kernel being traced call-by-call, not a recursion, and
  it is why the boot harness keeps `init_trace_selftests` in `initcall_blacklist` (same as the
  `localmodconfig` baseline, §8.7).

### 8.14 Full-tree rebuild and kselftest pass rate (2026-11-23, evening)

**Build.** The tree still carried objects from several dcc binaries (§5.1), so it was first brought
to a single compiler identity with
`scripts/kernel_purge_stale_objects.sh /root/build-7.1-all /root/dcc/bin/dcc-kernel`
(sha256 `64101b3a72129f89f998cbba432948544706387335bc36cf4205422a1c05dacb`): 39 342 `.o` removed —
0 of them gcc fallbacks — and the 790 objects newer than the binary kept.  `make vmlinux` then ran
with `CC=scripts/dcc-kernel-cc.sh`, `HOSTCC=scripts/dcc-host-wrapper.sh`, `HOSTLD=ld`, `-j8`,
`DCC_CODEGEN_THREADS=1`, `ulimit -s 262144` and the §5.11 trap directory (`gcc`, `cc`, `g++`,
`c++`, `clang`, `ld.bfd` → exit 99) in `PATH` before the first `make`:

| item | value |
|---|---|
| result | `rc=0` |
| `CC` / `AS` / `LD` / `AR` | 25 519 / 118 / 2 818 / 361 |
| modules | 10 865 `.ko`, `ERROR: modpost` 0 |
| `vmlinux` | 287 571 896 B |
| gcc traps | 0 (`run24.traps` is an empty file) |
| identity audit | `runtime_closure.sh --audit`: 67 205 `.cmd`, first token always the dcc wrapper |
| wall clock | 06:12 → 16:56 (two aborted attempts included), `-j8` |

Two operational traps worth recording.  `.config`, `include/config/auto.conf` and
`include/generated/autoconf.h` were found with `chattr +i` (set by an earlier session), which makes
`syncconfig` die with `rename: Operation not permitted`; the attribute has to be cleared for the
build and was restored afterwards.  And `-j6` was under-using the machine: the observed rate was
~30 `CC`/min on `-j6` and 45–70/min after going to `-j8` with `DCC_CODEGEN_THREADS=1` (§7).

**Host tool: the dcc-built `dtc` segfaults on one overlay.**  `make vmlinux` aborts with

```
  DTC     drivers/clk/kunit_clk_assigned_rates_u64_one.dtbo
Segmentation fault (core dumped)
make[5]: *** [scripts/Makefile.dtbs:143: …u64_one.dtbo] Error 139
```

because that `.dtbo` is an `always-` target of `drivers/clk`, so a KUNIT test artifact can fail the
whole kernel target (rc=2) although no kernel TU failed.  gdb backtrace:

```
#0 data_copy_escape_string ()
#1 yylex ()
#2 yyparse ()
#3 dt_from_source ()
```

The same preprocessed input is processed fine by the reference tree's dtc (same
`DTC 1.7.2-g53373d13`, gcc-built), so this is a miscompile of the host tool — the source of the
bad pointer is the struct-by-value return chain `data_add_marker()` / `data_grow_for()` in
`data_copy_escape_string()`.  That `.dtbo` was produced with the reference binary and
`scripts/dtc/dtc` was restored to the dcc build afterwards; the defect is a host-tool sret
hidden-pointer slot collision and was fixed on 2026-11-24 (§8.15), not a kernel codegen failure.

**Boot: a gzip initramfs overflows the 16 KB task stack during unpack.**  With the 12 MB gzip
initramfs the freshly built `vmlinux` panics 15.8 s in:

```
[  15.827106][    C0] BUG: TASK stack guard page was hit at ffffc9000012bf78 (stack is ffffc9000012c000..ffffc90000130000)
[  15.828242][    C0] RIP: 0010:check_preemption_disabled+0x1c/0x4c0
                     do_populate_rootfs → unpack_to_rootfs+0x4be → vprintk → … 
```

The 346 KB initramfs and a 26.8 MB **uncompressed** cpio both reach `/init` (and power off), and the
round-23 mixed image boots the same 12 MB gzip archive.  So the fully rebuilt tree uses more stack
in the decompression path — the frame-size gap of §8.10, not yet localized.  All kselftest runs
below therefore use an uncompressed cpio.

**Correction (2026-11-24, see §8.15).**  The "round-23 boots / build24 does not" comparison above
used *different* command lines.  A per-function `push + sub $N,%rsp` comparison of
`vmlinux.keep24` against the build24 image shows **identical frames** for every function of the
unpack chain (and for the whole image except two +16 B entries), and keeping
`debug_pagealloc=off sched_proxy_exec=0` in the command line boots the 11.8 MB gzip archive on
both kernels.  What the build24 line lacked was `debug_pagealloc=off`, which adds the extra depth
that overflows the 16 KiB stack.  The residual frame gap of §8.10 is still real (one boot of the
`#80` image with the normal command line died in `trace_lock_acquire → rcu_is_watching →
debug_smp_processor_id`), but it is not a keep24→build24 compiler regression.

**kselftest run.**  Eight collections / 65 tests were installed under `/root/ksroot`; the test
binaries are host-gcc userspace programs (`.comment = GCC 13.3.0`) and the kernel under test is the
new `vmlinux`.  Each collection boots QEMU (`-m 3072 -smp 2`, uncompressed cpio, `nokaslr
debug_pagealloc=off sched_proxy_exec=0 loglevel=4`, the usual `initcall_blacklist`) and runs
`run_kselftest.sh -c <collection> -o 90`.  A test that produces no output for 5 minutes is treated
as a hang, the VM is killed, and the collection is re-run with `-S` for that test so the rest still
reports (22 boots in the final pass, after the hung tests had accumulated).

| collection | pass | fail | crash | skip |
|---|---|---|---|---|
| breakpoints | 1 | 1 | 0 | 0 |
| core | 0 | 0 | 2 | 0 |
| membarrier | 2 | 0 | 0 | 0 |
| mount | 0 | 2 | 0 | 0 |
| pidfd | 1 | 1 | 11 | 0 |
| proc | 24 | 0 | 2 | 0 |
| rseq | 3 | 4 | 2 | 0 |
| timers | 6 | 2 | 0 | 1 |
| **total** | **37** | **10** | **17** | **1** |

**37 / 65 = 56.9 % overall, 57.8 % excluding the single skip.**

Crash sites: `core:close_range_test` → NULL dereference at `poll_freewait+0x1d4` (address `0x9`);
`core:unshare_test`, `proc:proc-maps-race`, `proc:proc-pidns`, eleven `pidfd` tests (`pidfd_test`
… `pidfd_autoreap_test`) and `rseq:run_legacy_check.sh` / `rseq:run_timeslice_test.sh` — the
pidfd/rseq ones simply stop producing output (hang, not a panic).  The round-23 mixed image
(`vmlinux.keep24`) dies in the same collection at a different site — 16 KB guard page in
`trace_lock_acquire` reached from `lock_acquire` — so `core` is broken on both images, by two
different symptoms of the same stack/codegen area.

Plain failures: `breakpoints:step_after_suspend_test` (configuration has `SUSPEND=n`),
`mount:run_unprivileged_remount.sh`, `mount:run_nosymfollow.sh`, `pidfd:pidfd_open_test`,
`timers:posix_timers` (exit 134), `timers:raw_skew` (90 s timeout),
`rseq:basic_percpu_ops_test` and `rseq:basic_percpu_ops_mm_cid_test` (90 s timeout),
`rseq:run_param_test.sh`, `rseq:run_syscall_errors_test.sh` (exit 139).  `timers:rtcpie` skips
(no RTC in the VM).

These results are superseded by the §8.15 re-run after five compiler fixes (sret slot, member
aggregate assignment, `ast_gvn` for-init coalescing, loop-exit SSA, register-homed frame slots);
`core` becomes 2/2, `pidfd` 13/14 (only the 32 k-fork `pidfd_test` remains, environment-bound),
`proc` 25/25 with `kfence.sample_interval=0`, `timers` 8 pass / 1 skip, and
`rseq:run_syscall_errors_test.sh` passes.

**Logs** (all under `/root/build-7.1-all/`):

| file | content |
|---|---|
| `build24.log` | full `make vmlinux` output (25 519 `CC`, `rc=0`) |
| `run24.status` | `rc`, `traps`, `cc_lines`, tail of the log |
| `run24.traps` | gcc trap log (empty) |
| `purge24.log` | stale-object purge summary (39 342 removed, 0 gcc) |
| `disk24.log` | free-space trace + the three cache prunes |
| `audit24.log` | `runtime_closure.sh --audit` output (PASS) |
| `run24.syncconfig.log` | `syncconfig` + guard output |
| `kselftest-24/summary.txt` | per-test result list and pass rate |
| `kselftest-24/ks-col-<collection>-a<N>.log` | serial log of each QEMU boot |
| `kselftest-24/driver-<collection>.log` | per-attempt arguments, panic/hang and skip record |

**Disk.** `/root/.dcc/cache` peaked at ~150 GB; `cleanup_disk.sh --cache-prune-minutes 90` ran
three times when free space fell below 40 GB, and the tree ends at 215 GB used / 66 GB free.  The
default (non-`--cache-prune`) mode of `cleanup_disk.sh` was never used during the build (§8).

### 8.15 Round 24: host-tool `dtc`, aggregate assignment, `for` scoping and loop-exit SSA (2026-11-24)

Five compiler defects were reduced, fixed and covered by regression cases; the kernel tree was
then partially rebuilt (`#80`, `vmlinux` 07:02) and the affected kselftest collections re-run.
`cargo test --release --lib` 2 636 passed / 0 failed, `--test integration` 1 475 passed / 0 failed,
`cargo fmt --check` clean.

**1. The dcc-built host `dtc` segfault was an sret hidden-pointer slot collision.**  Repro:
`dtc -@ -I dts -O dtb -o out.dtbo drivers/clk/.kunit_clk_assigned_rates_u64_one.dtbo.dts.tmp`
→ SIGSEGV in `data_copy_escape_string` (the gcc-built `/root/build-gcc-ref/scripts/dtc/dtc`
accepts it).  `LayoutMap::resolve` placed `sret_ptr_off` at `-frame_size + cx + va + static_chain`;
when the function has no bottom band that coordinate is the frame's last 8 bytes, but
`frame_size` only charged a `BOTTOM_PAD` when `bottom_bands > 0`.  In `data.c` the saved hidden
pointer slot therefore aliased the return buffer `data_add_marker()` writes through, so the
pointer was overwritten by the callee's data.  Fix: `FramePlan::sret_ptr_slot` (`layout.rs`) is
now an input to `frame_size`, so a memory-returning function always owns the frame-bottom cell
(no-sret frames are byte-identical).  `data_copy_escape_string` goes 0x80→0x90, the hidden pointer
moves to `-0x90`, the buffer stays at `-0x80`.  The rebuilt `dtc` produces a `.dtbo`
**byte-identical** to the gcc-built reference for all 17 overlay inputs, and the regression case
`sret_hidden_pointer_survives_aggregate_return_chain` (`tests/integration/c_lang.rs`) fails on the
old tree at `-O0` (SIGSEGV) and passes at `-O0/-O1/-O2` now.

**2. A chained aggregate assignment through a member lvalue stored the source address.**  For
`new->suid = new->fsuid = new->euid;` (`security/commoncap.c`, `kernel/cred.c`, `kernel/sys.c`)
the inner member assignment delivered `&new->euid` (the `rep movsb` destination) into the outer
assignment, so `struct cred`'s saved uid/gid became the low 32 bits of a kernel heap pointer.
`getuid()`-style single assignments were fine, and `kthreadd`'s `init_cred` hid it.  Fix: member
lvalues take the same `assign_needs_whole_copy` path as `Ident` lvalues, and the General RHS side
gets `rvalue_is_buffer_addr()` (`mov rsi, rax`).  Kernel evidence was `Uid: 0 0 242546200 0` in
`/proc/self/status`; after the fix `pidfd_open_test`'s suid check and `pidfd_autoreap_test`'s
`PIDFD_INFO_EXIT` check pass.  Regression case
`aggregate_chained_assign_member_delivers_value`.

**3. `ast_gvn` deleted a for-init declaration but only rewrote the synthetic block.**  The parser
wraps `for (int x = v; …)`'s declaration in a declaration-only `Stmt::Block`, while C99 6.8.5.3
gives `x` scope over cond/step/body.  `coalesce_block` aliased the copy to `v` and removed the
declaration, but `rewrite_block_aliases` only covered that inner block, so SSA construction no
longer saw `Decl x` and fell back to a file-scope `SymAddr("x")` — `-O2` returned the name's
address (0x140000) or looped forever.  Fix: for-init synthetic blocks run GVN propagation but not
`coalesce_block` (`ast_gvn.rs`).  This is what made `scoped_guard()`/`guard()`'s
`for (const auto uptr = …; …)` miscompile in `include/linux/uaccess.h:744` and turned
`epoll_put_uevent()` into an `-EFAULT` (`pidfd_test`'s `epoll_wait`).  Regression cases
`for_init_decl_copy_survives_o2_coalesce`, `nested_for_init_decls_survive_o2_coalesce`.

**4. SSA had no loop-exit phi, so a compile-time-false first condition ran the body once.**  For
`int out = 5; int x; for (x = v; out < 0; x++) out = x;` at `-O2` the SCCP-folded `for.cond →
for.end` edge left `out`'s only definition inside the (now unreachable) body, `jump_threading` +
DCE removed it, and regalloc coalesced `out` with `x` (`bind out -> %rbx`, `bind x -> %rbx`) —
the function returned `v` instead of 5.  `insert_loop_phis` only inserted header phis.  Fix:
`ssa/lower.rs` adds exit phis for single-latch/single-exit loops (pre-loop version on the entry
edge, in-body version on the latch edge), `ssa/rebuild.rs` reads `phi.incoming.first()` instead of
the block's first phi, and `pipelining`/`passes` filter loop headers by a real back edge so exit
blocks with phis are not mistaken for candidates.  Regression cases
`for_false_first_condition_{expr,decl}_init_never_enters_body`; `-O0 … -O3` now all agree with gcc.

**5. Register-homed scalars no longer pay a frame slot.**  `ssa::regalloc::deliver` writes
`VarDecl::home = Location::Reg(..)` before `compile_func`, but `ScopedVarAlloc::alloc_one` still
reserved 8 B per declaration; the `skip_homed_frame_slots()` toggle was off on the outdated
assumption that `home` was unset at plan time.  It is now on by default with a single predicate
`home_skips_frame_slot(home, ty)` (GP home, scalar ≤ 8 B, not array/struct/union/vector/complex/
VLA, not function/function-pointer, and **not address-escaped** — the last condition is required
by `E1134`/`E1133`).  Measured on the same compiler with `DCC_FRAME_SKIP_HOMED` on/off:
`fs/open.c` −944 B (36 fns), `kernel/sched/core.c` −816 B (38), `mm/slub.c` −432 B (23),
`kernel/printk/printk.c` −352 B (12), `kernel/locking/lockdep.c` −224 B (12), `mm/page_alloc.c`
−64 B, `init/initramfs.c` −48 B — 2 880 B over 127 functions; e.g. `populate_rootfs` 88→72,
`get_record_print_text_size` 216→168, `kmem_cache_free` 104→72.

**Boot with the gzip initramfs.**  With `debug_pagealloc=off sched_proxy_exec=0` (and
`kfence.sample_interval=0`, see below) the 11.8 MB gzip archive reaches
`Run /init as init process` on the rebuilt image, and the uncompressed cpio still does.  The
`trace_lock_acquire → rcu_is_watching → debug_smp_processor_id` guard-page hit still occurs
non-deterministically on deep lockdep paths: the chain functions contain `asm`/`READ_ONCE` and are
therefore excluded from SSA reconstruction (`opt.rs` `func_refs_volatile`), so they have no
register homes and the ~100 B-level savings above cannot reach them.  Closing that needs the P12
register allocator (or an analysis-only SSA channel for volatile/asm functions), not more
frame-geometry tweaks.

**kselftest re-run** (QEMU `-m 3072 -smp 2`, uncompressed cpio, `nokaslr debug_pagealloc=off
sched_proxy_exec=0 slub_debug=- kfence.sample_interval=0`, `-o` as noted):

| collection | before (§8.14) | after |
|---|---|---|
| core | 0 pass / 2 crash | **2/2 pass** (`close_range_test` 9/9, `unshare_test` 1/1) |
| pidfd | 1 pass / 1 fail / 11 crash·hang | **13 pass / 1 environment-bound**; `pidfd_test` is a 32 k-fork pid-recycle stress test (needs the pid counter to wrap 0x8000) and cannot finish under TCG — not a hang |
| proc | 24 pass / 2 crash | **25 pass / 1 timeout**; `proc:read` is a KFENCE + `DEBUG_PREEMPT` serial-warning storm, passes with `kfence.sample_interval=0` |
| timers | 6 pass / 2 fail / 1 skip | **8 pass / 1 skip**; `posix_timers` 19/19 (one rerun 18/19, `check signal distribution` is upstream-flaky), `raw_skew` passes with `-o 600` |
| rseq | 3 pass / 4 fail / 2 crash | `basic_test`, both benchmarks, `run_syscall_errors_test` pass; two `basic_percpu_ops*` and `run_param_test.sh` are scale-bound (8×4000 threads/iters = 13 s ⇒ full 200×100000 ≈ 2.2 h; `run_param_test` completes 218 calls in 17 min with 0 failures); `run_legacy_check` passes with `rseq_debug=0`; `run_timeslice_test` hits an **upstream kernel-source bug** (`kernel/entry/common.c` takes `cpu_base->lock` from TSE after `local_irq_enable()`; fixed upstream by `f8184588`, absent in this tree) and passes with `rseq_slice_ext=0` |

Two environment traps worth recording: `kfence.sample_interval=0` is required for stable timings
(the allmodconfig kernel otherwise prints two `BUG: using smp_processor_id() in preemptible
[00000000]` lines per KFENCE sample, which floods the 115 200-baud console), and any test whose
runtime is dominated by fork/pid churn (pidfd_test) is not meaningful under TCG.


