# Architecture

```
 user's files (outside repo)             VIctory
 ───────────────────────────             ─────────────────────────────────────────
 game assets ──────────────────────────► victory-pipeline + victory-game
                                         (victory-formats, victory-shader)
                                                    │
                                                    ▼
                                         cache_dir: converted data
                                                    │
 game executable ─► victory-loader ────► title code (native x86-64)
                    prepare, map, bind      │ imports
                                            ▼
                                         victory-hle ── host Windows (shared APIs)
                                            │ D3D12.X
                                            ▼
                                         victory-gpu ─► host D3D12
                                            │ shaders at pipeline creation
                                            ▼
                                         victory-shader ◄─► cache_dir
```

Shaders are translated when the title creates a pipeline, from the bytes it
passes, wherever it loaded them from (executable, archive, memory).
Converting them ahead of time from files is only a warm-up.

## Crates

| Crate | Role |
|-------|------|
| `victory-core` | config, asset-policy guard, logging |
| `victory-pe` | read-only PE32+ and import-library analysis |
| `victory-loader` | prepare, map, bind and start the title image |
| `victory-hle` | console API implementations, host pass-through policy |
| `victory-gpu` | D3D12.X objects, command lists and GPU memory → host D3D12 |
| `victory-shader` | Xbox shader containers → host shaders |
| `victory-formats` | the GPU's texture layouts (sizes, tiling, detiling), audio codecs; planned: BCPack |
| `victory-pipeline` | converter trait, content-addressed cache |
| `victory-game` | Grand Theft Auto VI-specific formats, build identities, hooks |
| `apps/victory` | command-line front end |
| `xtask` | asset-policy check, git hooks |
| `tests/fixtures/hle-probe` | a stand-in "title" (our own code) for loader tests |

Everything except `victory-game` is platform-level and can be tested with
any Xbox Series title.

## Import resolution

For every `dll!function` the title imports, in order:

1. our implementation in `victory-hle::modules` (always wins);
2. the host's own function, if `HostPolicy` allows that DLL;
3. an export of a DLL the title ships beside its executable, mapped like
   the executable (only DLLs neither of the above serves);
4. a generated stub that names the import when called (`--unimplemented
   trap` breaks into the debugger and aborts; `zero` logs once and returns 0).

`LoadLibrary*` of a console-only DLL we implement (e.g. `xgameruntime.dll`)
returns a pseudo handle; `GetProcAddress` on it finds our functions.
`LoadLibrary*` of a title DLL returns its mapped image, mapping it first if
nothing imports it. By name, as by import, a title gets only host DLLs
`HostPolicy` passes through, and `GetProcAddress` on one returns our
override where import binding would.
`QueryApiImpl` hands out our runtime objects by provider and interface id
(`victory-hle::modules::xgameruntime` lists the areas); online areas answer
as an offline console. Game saves are files under `VICTORY_DATA_DIR`.

Title storage is a drive on the console, and titles build paths on that.
`victory-hle::modules::files` binds every path-taking title import
(kernel32 and the C/C++ runtime) and rewrites paths on a virtual drive to
the host folder behind it; persistent local storage is one such drive over
a folder under `VICTORY_DATA_DIR`. Other paths reach the host unchanged.

An exe's code reaches its static TLS as slot 0; mapped as a DLL it gets
another slot, so the loader redirects those loads (`victory-loader::tls`).
`victory run --execute` installs a crash reporter that names faults as
`module+rva` and unwinds the faulting thread's stack
(`victory-loader::crash`).

`victory census` shows this classification without running anything (it
does not map title DLLs; `victory run` without `--execute` does).

## Shaders

`victory_shader::ir::build` turns a native program into SSA, one
instruction per machine instruction. `victory_shader::structure` then
removes EXEC: lane masks become per-lane booleans, wave-wide mask tests
become per-lane branches, and vector instructions keep a guard only where
a lane can reach them with its EXEC bit clear. `victory_shader::resource`
traces each descriptor and scalar memory address to the root parameter it
comes from (table, heap, root descriptor or constant). A descriptor a
waterfall loop reads from the first lane (`v_readfirstlane_b32`) is traced
to the per-lane load or choice that gives each lane its own (a mask's
`v_cndmask_b32`, or an if/else whose arms each set it: traced on the paths
the lanes take, from structurisation), and accessed with a non-uniform heap
index in one pass. `victory translate`
runs every shader it finds (containers, SGD5 files) through these and
lists what they cannot handle yet.

`victory_shader::emit` writes the translated program as a DXBC container
(`SFI0`, `ISG1`, `OSG1`, `PSV0`, `HASH`, `DXIL`). `victory validate`
parses dumped modules, runs `dxil.dll` over each (the validator signs in
place, so a clone is what a second pass sees) and with `--host` also
creates a pipeline from each on an empty root signature with the debug
layer on, so a module the host will not take reports the host's own
message without running the title. A run with `VICTORY_CAPTURE` writes
the modules a refused pipeline carried into the capture folder, and the
console containers of the shaders that did not translate
(`failed-<stage>-<hash>.bin`), so `victory translate <folder>` reproduces a
refusal offline: the fix loop is a compile and a folder of shaders, not a
run of the title. `victory validate` exits nonzero when the validator
rejects a module (host refusals are reported but not fatal), so a capture
folder gates a script.

A descriptor a program only ever reads as *data* - an `s_load_dwordx4` or
`_x8` from a `ResourceHeap` root, whose kind the program never names - is
read from one root SRV (`t0xE0` in space 1, one more root parameter) that
covers a host buffer of every slot's console dwords: type and dims for a
view, record count and stride for a buffer, zero for the console addresses
and formats that have no host value. The emitter lowers the load to raw
buffer loads at the heap byte address the program computed, and a buffer
whose stride the program never names gets it from that dword at run time
(`index * stride + off`), so no compile-time stride is needed. The
parameter's register is above 63 so it cannot collide with a title root
parameter index.

A translated program keeps the console's lanes: where its lane mask or
its shared-memory handshake spans a wave, the module declares the
console's wave width in PSV0 (64 for a wave64 title), because the host
lane must be the console lane. A host whose maximum wave lane count is
smaller - every NVIDIA GPU reports 32 - refuses such a module from
`CreateComputeShader` with E_INVALIDARG, so those pipelines stay dropped
until the program's wave is emulated on a narrower host wave. That
emulation is out of scope for now: it changes every lane mask, `ballot`
width and LDS handshake, and the title's wave64 modules are compute
shaders costing 0.1-8 draws a frame each (the mesh shader that cost the
most, `910b4be059bfb28f` at 497 draws a frame, is wave32 and now makes a
host pipeline on an NVIDIA device). A wave64 module is reported as
refused, not rejected. Only a
pixel wave has quads, so `sample` with an implicit level of detail
appears only in pixel shaders; every other stage samples the level the
console samples (zero, plus the bias where the instruction has one).
