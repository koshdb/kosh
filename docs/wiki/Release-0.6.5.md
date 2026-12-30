# Kosh 0.6.5 release checks

[Downloads](https://github.com/koshdb/kosh/releases/tag/v0.6.5) · [Source](https://github.com/koshdb/kosh/tree/v0.6.5) · [Build and installer tests](https://github.com/koshdb/kosh/actions/runs/52746727719)

## Upgrading

The installer includes SQLite. Open Marketplace with **Cmd/Ctrl+7** to install a matching driver for another engine. Existing connections keep their settings. For [offline installation](Workbench.md#install-a-driver-offline), copy the matching [driver](https://kosh.cc.cd/drivers/) to the target machine. Match the Kosh version, operating system and CPU architecture. Open the driver in Marketplace and press **F** to select the file. [Driver guide](Database-Drivers.md).

## Sessions

The three new service drivers were exercised on a Linux workstation against isolated instances of RabbitMQ, Jenkins and a Kubernetes API server with etcd. Each test browsed seven records across three pages, checked the supported collections and rejected unsupported requests. Each driver reused one TCP socket for active browsing. A three-second idle timeout in the test closed that socket. A new request resumed browsing and explicit disconnect stopped the worker. The normal idle timeout is two minutes.

These services support read-only browsing. The tests used synthetic data and a dedicated namespace for Kubernetes. A separate check used local libSQL. Hosted Turso was outside this run.

Each process maintains its own sessions. Two different host aliases can address the same server. Drivers such as MongoDB may also use monitoring sockets. Check [Sessions](Workbench.md#control-server-load) before disconnecting a profile with pending changes.

## Peak memory during the installer checks

Each run restored 12 tabs across three SQLite profiles. Figures are decimal MB for this workload. The desktop has no fixed memory ceiling.

| Platform | Built-in SQLite | Dedicated workers |
| --- | ---: | ---: |
| Windows x64 | 79.2 | 128.9 |
| Windows Arm64 | 89.0 | 132.4 |
| Linux x86-64 | 42.6 | 85.4 |
| Linux Arm64 | 38.8 | 80.7 |
| macOS universal on Apple silicon | 94.0 | 118.8 |

Windows and macOS sampled the desktop and its workers during five queries and grid edits. Linux ran four queries and used the larger of the sampled combined resident memory and the desktop high-water mark. Drivers, data, graphics and extensions can change these results.

## Previews and packages

The PDF check rendered two pages in separate processes and rejected invalid input. The Linux S3 fixture checked navigation, text selection, zoom and local page turns on one connection. The workstation test used a virtual audio output to check mute, pause, clock progress and seeking.

Both Windows architectures ran WAV and H.264 playback checks with a test copy of libmpv 2. Windows and Linux users need the optional runtime for in-app playback. macOS uses AVFoundation.

Each installer job ran 14 Marketplace tests and exercised the packaged driver lifecycle. The six driver indexes cover 72 optional binaries. [SHA256SUMS.txt](https://github.com/koshdb/kosh/releases/download/v0.6.5/SHA256SUMS.txt) covers all 103 downloads.
