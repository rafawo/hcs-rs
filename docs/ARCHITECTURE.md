# Architecture

How hcs-rs is put together, for people who change it. The [README](../README.md) says what it does, and [adr](adr/README.md) has the decisions behind the bindings and errors.

## Layers

Each layer uses the ones below it, and never the ones above.

```text
container    utility_vm    guest           run things
layers       storage       wim             images and disks
computecore  computenetwork  computestorage  hypervdevicevirtualization  cimfs  sockets
schema       netschema                     the documents, on any OS
dll  ffi  handle  error  json  sync
access_lists                               shared by all, private except handle
```

- **The bottom** has what every module needs, once. `dll` looks functions up at run time, `ffi` converts strings, GUIDs and results, `error` words errors, `json` reads and writes documents, and `sync` has the promise, the callback registry and the background futures that asynchronous code is built on. `access_lists` has the turns to change who can open a file. Look here before you write a helper.
- **The documents** are plain serde types. They know nothing of Windows.
- **The wrappers** have one Rust function for each C function, take documents as strings, and hold no opinion. The exception is `computenetwork`, which also takes the `netschema` types with the `schema` feature.
- **Images and disks** and **running things** do what [hcsshim](https://github.com/microsoft/hcsshim) does in Go: the sequences of calls, and the documents, that make a container. [Not there](#not-there) lists what it has besides.

`container`, `utility_vm` and `guest` refer to each other: a container can be in a VM, and a command can run in either, or through the guest's agent. What containers and VMs do in the same way is in `container::system`, and what they ask of the HCS service itself in `container::service`.

## Conventions

- **windows-sys never shows.** No public signature has one of its types. CI checks the documentation for them.
- **`unsafe` stays at the call.** Each `unsafe` block has a `SAFETY` comment, which clippy checks, and safe code around it. The few unsafe public functions take raw handles or pointers.
- **Blocking and async are one implementation.** Above `computecore`, the `*_async` form has the code, and the blocking one is `block_on` of it. In `computecore`, both wait for the same `Operation`. No runtime is needed: a callback of HCS or of the Windows thread pool wakes the task. A blocking wait takes a timeout, as an `Option`. The async form has none, since runtimes have their own.
- **Async code never blocks the thread that polls it.** It calls Windows through `computecore::run_blocking`, which takes a thread of the crate's own pool, unless `block_on` waits for the future here. `ComputeSystem::call_async` and the `*_async` functions of `computecore` always do, since HCS can take its time for any call. A future may also be dropped at any await, and then the rest mustn't block that thread either. So `computecore::Held` has what an async function works on if dropping it waits, such as a container, and drops it on another thread. What has to go on without the future, such as the creation of a process, goes through `computecore::to_the_end`.
- **Windows never gets a pointer to a callback.** It gets a key of a `sync::Registry`, so a call that comes late, after the callback was removed, does nothing.
- **Things that stop or undo on drop** also have a method that does it and returns errors, such as `close`.
- **What the crate picks, the caller can pick.** Every automatic choice, such as the place of a disk in a VM, has a method or parameter to make it.
- **Schema fields** are named after Microsoft's reference, with `#[serde(rename)]`. What a version after 2.1 added says so in its documentation, and what the reference lacks says that. Newer flags and numbers are `Option`s, because HCS tells a zero from nothing. So is what an answer can lack, if a default value would be a lie. There is no cargo feature for a version of Windows: the host's build is only known at run time.
- **Reading a schema document** works with any version of HCS. Every struct has `#[serde(default)]`, so any field can be missing, and every enum ends with `#[serde(untagged)] Other(String)`, which keeps a name that the crate doesn't know. Only requests that are an enum of operations with their details refuse one. What the crate reads itself goes through `json::from_json`, for which a `null` is a missing field, as in Go. `tests/schema_reference.rs` checks the types.
- **Untested code says so**, in the item's documentation and in the README's "What is tested".

## Hard-won facts

The code has comments where Windows is surprising. These concern more than one place:

### Compute systems and what runs in them

- Closing the last handle of a compute system stops it in the background, with its files still in use. Everything here terminates, waits, and then closes.
- HCS replays a system's exit to a callback that is registered after it. The exit futures rely on that.
- Many functions of HCS wait inside the call, not only in its operation. `HcsCreateProcess` returns when the process has started, `HcsModifyComputeSystem` when a Linux VM's agent has answered, and `HcsSignalProcess` for some signals when the program has ended. While a Linux VM is paused, calls for the processes of its containers don't return at all, and `HcsEnumerateComputeSystems` doesn't either, in any program.
- If the Host Compute Service ends, containers without a VM end with it. VMs run on, and the handles of this program lead nowhere, so closing them stops nothing any more. So `Machine::stop` opens the VM by its ID then. `utility_vm::LATEST` knows whether the ID still means that VM. The Host Network Service counts such a container in its namespace for good, so closing it takes it out.
- HCS completes a shutdown only when the system has stopped, however long that takes. For a container without a VM, it doesn't even return from the call before the container's programs are done. So `container::system::shutdown` makes the call on another thread and doesn't wait for it. Then a caller's limit on the wait for the exit works.
- HCS never calls back about an operation whose handle is closed, although the call goes on. So a change to a VM happens even if its future is dropped. `utility_vm::resources` keeps the request until its answer is known, and only then notes how to take the change back. A removal stops at the first step that fails, so that nothing is taken away which the guest still uses.
- Microsoft doesn't say what happens if the handle of a process is closed while HCS works on a request made through it, and hcsshim never does that. So what goes on in the background, such as the end of the input or a `kill_on_drop`, keeps the process until HCS has answered, and then `computecore::drop_on_pool` drops it outside of HCS's callback. A call on another thread has the handle from `Object::share`, and an operation has copies of the sockets and files that it was given.
- HCS hands out the pipes of a new process once per call. `HcsGetProcessInfo` has others, for the same streams.
- HCS has a handle of its own to the pipe of a process's input. So the input ends only when the crate has closed its end and HCS got the request to close the other one. `ChildStdin` does both, in that order.
- computecore.dll can lose the exit of a process. `HcsCreateProcess` signs up for the process's events, and then takes a note of that. If the process ends in between, the thread that gets the news may not find the note, and never signs off. When a later process gets the same place in the library, its own sign-up is refused, which only the library's log says. So calls that give a handle run with a high priority, in `object::undisturbed`, and opening tries again. Without that, 1 of 850 commands that ended at once was lost, with 12 threads, and with it none of 250,000. The waits for a process also ask every now and then whether it is still there, so that none waits forever.
- computecore.dll may never finish closing the handle of a system or a process that ends at that very moment. The thread that closes it and the one that has the news of the end each count themselves out, and then wait for the other one. The last of them goes on without waking the first, which waits forever. If that is the one with the news, the closing thread waits for it too. Of 383,400 handles that were closed within about a millisecond after the program had asked for the end of their processes, 34 hung, and none of as many that were closed after the news of it. So another thread closes the handles, and `Object` stops waiting for it after a few seconds. With that, 2.3 million of them were dropped at such a moment without a hang.
- If a process of a Windows VM ends at the moment when the VM is paused, HCS itself never gets to know that, and says that the process still runs. Only a signal or a kill finds out, since the VM's agent answers them. So once one of them is told that the process is gone, `Child` gives HCS one more second to say how it ended, and then its waits fail. hcsshim does the same.
- `HCS_E_INVALID_STATE` doesn't say that a process is gone. HCS also answers it for one that runs on, while its container is shutting down or its VM is paused. The process's properties tell the two apart. So a `kill` fails then, and `ChildStdin` ends the input as soon as HCS can reach the process again.
- Windows reports to one completion port what becomes of all requests on a pipe or socket, also of those that somebody else makes with another handle to it. So for `computecore::request`, a report only says that a request may be done, and the request's own memory says whether it is. Never take what a report points to for something of this crate. Whoever waits is woken by the thread that took the report, and may block it. So there is always another one that waits for reports.
- When a thread ends, Windows cancels the requests that it started, unless they have no event and their handle reports to a completion port. So no request here has an event.
- The end of the data in a pipe in message mode is an empty message. Who reads bytes misses one that is right behind data, so `PipeWriter` waits until everything was read before it sends it.
- Setting a job object's limits replaces all of them, and fails if the job has an affinity for a processor group. `container::job` takes that off first, and puts it back.
- HCS takes the storage limits of a container in its document, but doesn't apply them, and creates no container in a VM that has some. So `Container::set_storage_limits` sets them on the container's job object, which only the system account can open.
- For a container without an HCN namespace, HCS makes a network compartment, which stays until Windows restarts, on the host or in the container's VM. After 4,095 of them, no program can create a container. So `ContainerBuilder` gives a container without a network an empty namespace, and `Container::close` deletes it.
- Only a process in a host-process container sees the image's files, so `cmd.exe` has to start the programs there, and Windows uses it for batch files everywhere. It takes `&`, `%` and quotes in an argument for its own, unless `container::quoting` and `container::host_process::shell` escape them.
- HCS has a current folder of its own, so a relative path means something else to it. `json::host_path` puts absolute ones in documents, and `ffi::WideArg::path` passes them to functions.
- In documents, and from the guests' agents, HCS's own codes start with `0xC037` instead of `0x8037`. `error::from_document` translates them.

### Guests and their agents

- A Linux guest finds new disks in its own time, and doesn't always notice that one is gone. So before HCS detaches a disk, `utility_vm::resources` lets the guest's agent wait for it and then unplug it.
- The agent of a Windows guest only finds disks on the first SCSI controller.
- HCS reports the exit of a process in a VM only after the host has read its output, as far as the pipe doesn't hold the rest. It also doesn't tell a process that the host closed its output, so that one stops when the pipe is full, and its exit is never reported. If its container ends in such a state, HCS gets no answers from the VM's agent any more, whoever asks, until somebody reads the rest. So when the output of a `Child` is dropped, a `PipeReader` goes on reading it in the background.
- While a Windows VM is paused, HCS says that it ended the input of a process in a container, but the process never gets to know. So `ChildStdin` waits until the VM goes on before it asks for that.
- A Linux guest's agent closes the output that nobody asked for, and the process then ends when it prints, or prints into the next file that it opens. In a host process container in a Windows VM, printing fails. So `Command` asks for these pipes anyway, and throws away what they bring.
- If a container in a VM stops while HCS waits until the VM's agent answers a request for it, HCS may never read the answer, nor anything else from this agent. Then every request for the VM waits forever, whoever makes it. HCS's own wait for the exit of a process counts too. It is easy to get there, as Windows stops a host process container with its last process, and a Linux container stops with its first one. Closing the former right after its last command did it in 1 of 70 tries, and asking for the processes of the latter in 1 of 100. So `Container::start` keeps a process running in a host process container. Whatever asks something of a container gets its system from `Container::settled`, which waits until the container has stopped if the process that it stops with has ended. If nobody knows which process that is, `close` and `terminate` first wait a moment in any case. And once somebody has called `shutdown` or `terminate`, `settled` fails: listing the processes of a Windows container all the time while it shut down got there in 1 of 30 tries. Only the `shutdown` of a Linux container doesn't count, because such a container may ignore it.
- Linux's agent connects a process's streams before it answers, but never if its policy forbids them, and it doesn't say so. So each stream waits for its connection when it is first used, or for the process to exit.
- If the process that a container in a VM stops with ends, the VM's agent sends its exit code and the news of the container's end at almost the same time. If HCS gets the news first, it ends all waits for the process with `E_ABORT` and forgets the code. That happened to 1 of 50 Linux containers, and to 1 of 250 host process containers without a process that keeps them running. So `UtilityVm::linux` starts the agent with `GOMAXPROCS=1`: its goroutines take turns then, and the one with the exit code nearly always gets to send it first (HCS forgot 1 of 47,000 then). hcsshim doesn't have this problem in Linux VMs, as it talks to the agent itself, and neither has a `GuestConnection`.
- Linux's agent takes the ID of a container once in a VM's life, and gives a network namespace with a certain ID to one container only. So the namespace of a Linux container gets a new ID in the guest, whatever its ID on the host is.
- HCS doesn't tell Linux's agent when a container is closed. So `runc` would remember it, and the first process of one that was never started would go on waiting, and use the container's disks. `utility_vm::resources` has `runc` delete it.
- The agent of a Linux guest stops if it sends its log and nobody reads it, and then the VM crashes. So `guest` reads it on a thread for as long as the VM runs.
- It also crashes, and the VM with it, if it has an answer for the host while it isn't connected: hcsshim's `bridge.go` then sends on a channel that it has closed. There is such an answer whenever a process ends, as this crate asks for the exit of each one when it starts, like hcsshim and HCS. So the VM keeps its `GuestConnection` open, even if the caller has dropped it. Nothing helps when a VM starts again from a file, as a clone or on another host: the agent needs 0.1 seconds to connect again, and a process that ends until then crashes the VM. Two kinds of VMs run on with an agent that can't connect at all: the source of a migration that was taken back, and one whose agent was HCS's when `vmcompute.exe` crashed.
- A pause ends the Hyper-V sockets to a VM, except for those with the option `HVSOCKET_CONNECTED_SUSPEND`.
- If a read of a Hyper-V socket is cancelled, or the socket closes before it is done, Windows ends the whole connection, and the other end gets only 16 KiB of what it hasn't read yet. That isn't so for a read without a buffer, which is done when there is something to read. So `computecore::socket` waits with such a read, and then takes what has arrived. It also throws away what nobody has read before it closes the socket, which has the same effect otherwise.
- If the host has shut down its sending on a Hyper-V socket, and a program in a VM closes the other end before the host has read everything, the VM never stops any more. Closing the whole socket is safe. So only `close_write` and `PipeWriter::finish` shut down the sending, and their documentation has a warning. From then on, 64 reads with buffers run ahead of the reader, which is enough for short answers: of 48,000 with up to 20,000 bytes, all were complete, and the VMs stopped. Every piece that the other end sends needs one of them, so it isn't for answers of 500 small pieces, where 1 in 600 left such a VM. Longer ones from a Windows VM lose their end in 2 to 6 of 1,000 connections, with an error, as Windows closes the connection too early. It never does that if the host hasn't shut down its sending.
- Windows Server 2022 can freeze completely if several Hyper-V connections within the machine are used like this at the same time: one end has shut down its sending, and the other sends many pieces and closes. So the tests of such connections take turns.
- On Windows Server 2025, HCS tells the source of a live migration that the transfer worked, although the destination failed at the very end. If the connection breaks, or the other VM ends, it answers only after five minutes. The events of the migration tell the truth at once. So `UtilityVm::send` and `receive` open the VM once more to get them, and only succeed if both the answer and the event say so.
- The Host Compute Service crashes there if the source finishes a live migration whose transfer failed, whether it is to resume or to stop the VM. So `UtilityVm::finish_migration` refuses it. Windows ends such a VM after five minutes. If it had come by a migration itself, the service also crashes when it ends, whoever ends it. Nothing in this crate can prevent that.
- If the migration only fails after the whole VM was sent, the source is paused, and Windows can neither go on with it nor ends it. Finishing it with "Resume" fails then, but doesn't crash the service, and leaves a paused VM that HCS can save. So `UtilityVm::save` does that first, and the VM can start again from the file.
- A VM that is paused or resumed while its live migration isn't finished doesn't end any more, until somebody ends its worker process, `vmwp.exe`. So `UtilityVm::pause` and `resume` refuse that.
- If the destination of a live migration differs from the source, such as in the number of processors, it can't go on when the migration is finished, and then ends by itself. The Host Compute Service crashes if somebody finishes that migration once more, now and then already the first time. So `UtilityVm::finish_migration` refuses the second call, and the documentation of `UtilityVm` resumes the destination first and stops the source afterwards, which can go on if that fails.
- A VM can't open a file without access for its own account, not even one that it writes its saved state to. `grant_vm_access` gives it. An access list has room for about 1,600 VMs, and `HcsRevokeVmAccess` also removes an entry that all VMs share. So `utility_vm::resources` takes back only what it added.
- Windows changes an access list by reading it and writing it back. So if two programs let VMs open the same kernel at the same time, one of them fails, or its change gets lost. So everything here that changes a list waits for an `access_lists::Turn`, which programs with this crate share by a named mutex.

### Layers and disks

- The tar crate ends a PAX record at its first newline, also in the middle of a file capability, and only writes keys that are text. So `layers::archive` reads archives, and writes the PAX headers. No export uses the crate's builder, which ends the archive when it is dropped, also after an error.
- An image can have the same layer twice: every build step that changes nothing adds the same empty one. overlayfs refuses that, so only the upper one is used.
- overlayfs ignores the mark of a folder that hides what is below it if the folder is the root of a layer. So `layers::linux` reports such a layer, and `pull_linux` leaves out the ones below.
- An ext4 disk without a journal, such as the ones that hcsshim makes, only says in its superblock's state that it is mounted or wasn't unmounted cleanly.
- Windows refuses to rename a layer's folder while a container or a VM uses it, or a mounted sandbox from which one of its files was read. So `LayerStore` renames a layer before it deletes it, and one in use stays whole.
- `HcsExportLayer` copies a layer's registry changes, and fails if there are none, as in layers that were built on Linux. It leaves out a utility VM image without an error. `layers::export_layer` says which of the two it is.
- HCS can't export a sandbox that was never mounted, since mounting it sets up its registry. `layers::export_sandbox` mounts it for a moment.
- computestorage.dll doesn't check the pointer to a document. So a call without options passes `{}`.
- A sandbox refers to its layers by their IDs, and can only be mounted again with the same ones. `storage::layer_id` always gives the same ID for the same folder name.
- `\\?\Volume{...}` is a device, and only `\\?\Volume{...}\` is the folder on it. `computestorage::layer_vhd_mount_path` adds the backslash that Windows leaves out.
- Attaching the storage filters of several layers at once can time out, so `sync::lock_layer_filters` lets only one thread do it.
- Windows Server 2022 loses the volumes of some disks while others with the same ID come or go, such as the sandboxes of one layer. `HcsGetLayerVhdMountPath` waits for a minute then, and returns an empty path without an error. So `storage::volume_path` has virtdisk-rs wait for the volume first, which takes such a disk offline and online again.
- Windows Server 2022 uses a CimFS image for about a second after it was dismounted if this program has read from it through the cache, and sometimes for good if it is mounted and read again meanwhile. So `layers::cim` copies the registry of a parent without the cache, and `cimfs::remove_image` waits.

## Tests

| Where | What | Runs on |
| --- | --- | --- |
| `src/**` | Unit tests: the documents that builders write, parsers, ext4, callbacks | any OS, if the code does |
| `tests/schema_reference.rs` | Every type, field, name and version of the schema, in the source and in JSON, against `tests/schema_reference.json`: Microsoft's reference, and what hcsshim and real answers have beyond it | any OS |
| `tests/*.rs` | The rest, against the real Windows: containers, VMs, networks, layers, images from registries | Windows, as an administrator |

Each `dll_functions!` has a unit test that compares what the documentation says about versions of Windows with the DLL that is there.

GitHub's Windows runners can run containers and VMs, Linux ones too, so CI runs everything on Windows Server 2022 and 2025. Where the two differ, the tests ask `common::windows_build()` and check both. On a machine without the Containers or Hyper-V feature the tests fail. What the runners themselves can't do, such as CPU groups, prints `skipped` with the reason.

The Linux VMs need a kernel and an initrd. `scripts/linux-guest.sh <folder>` builds them with Docker, on Linux: WSL 2's kernel, and Alpine with the guest agent from hcsshim. Set `HCS_RS_LINUX_GUEST` to the folder. Without it those tests do nothing. In CI they fail instead, unless a job sets it to `none`, as the one for the minimum Rust version does.

The tests keep the images that they pull and the layers that they unpack in `%TEMP%\hcs-rs-tests`, about 1 GB, so that the next run is faster. Explorer can't delete layers, but this can:

```sh
cargo test --all-features --test layers -- --ignored deletes_what_the_tests_keep
```

`tests/data/ext4-disks.tar.gz` has small disks that Linux wrote, which the unit tests of `layers::linux` read. `scripts/ext4-disks.py` makes them, on Linux and as root.

```sh
# On any OS:
cargo test --all-features
rustup target add x86_64-pc-windows-msvc
cargo clippy --target x86_64-pc-windows-msvc --all-features --all-targets
cargo doc --target x86_64-pc-windows-msvc --all-features --no-deps

# On Windows, as an administrator:
cargo test --all-features -- --nocapture
```

## Not there

- A fake HCS, to test programs that use this crate without Windows. The documents can be tested anywhere, and CI has the real HCS.
- Checking a document against the schema version of the host. HCS refuses what it doesn't know, and says what it was.

hcsshim 0.16.0-rc.1 also has these. In brackets is what does it by hand here.

- **Programs around it:** the containerd shims, `runhcs`, `ncproxy`, the policy engine for confidential containers, and the forwarding of a Windows VM's event log.
- **VMs:** Linux VMs that boot from a disk or through UEFI instead of from an initrd (`UtilityVmBuilder::configure`, and `computecore::grant_vm_access` for the files), and with that Linux VMs on Arm64. Windows VMs that boot from block images of CimFS. A helper for virtual NUMA nodes (`UtilityVmBuilder::configure`).
- **Linux containers:** Several on one scratch disk, several layers on one device of persistent memory, and layers that are partitions of one disk. What the containers of a pod have in common: mounts from `sandbox://`, `uvm://` and `hugepages://`, and the hook of NVIDIA's tools (`LinuxContainerBuilder::configure`).
- **Containers in confidential Windows VMs:** Their layers and their scratch disk go through the VM's agent by hand, as `utility_vm::confidential` shows.
- **Host-process containers outside a VM:** A graceful stop, signals, a processor weight, details about the processes, and Windows Server 2019.
- **Networks:** The older API of the Host Network Service, which has an endpoint's traffic counters on versions before Windows Server 2025 too, and a list of its features.
- **After a live migration:** Connecting again to the standard streams of the programs that run already.
