# Security boundaries

Use reviewed local packages, synthetic identifiers and a private output directory. Never use real payment data, secrets or customer records. The runner does not contact payment services or execute scenario commands. An `http-json` resource sends GET requests to loopback ports only; do not forward such a port to production. The matching rows it reads are stored in the evidence. Schema references are embedded. Interpolation uses only declared scalar values. Payment keys stay in process and are omitted from captured records and action events. Other fields, assertion filters, diagnostics and raw printer bytes may contain their literal inputs.

A package has one world and up to 16 scenarios, each file at most 128 KiB. Each scenario has up to 256 sequential steps and 64 variables. YAML depth is bounded, anchors, aliases and merge keys are disabled. Action and wait deadlines are 1–60,000 ms. Other steps use 2,000 ms. The only resources are exclusively owned in process. No adapter or CLI argument accepts a shell program from a package.

Scenario paths are checked relative to the canonical world directory. Symlinks, parent traversal and absolute names are rejected. Keep the source and output trees under exclusive control throughout a run. These checks do not defend against a local process racing filesystem mutations. The process uses OS file permissions. The output directory is operator-selected. Append-only checks apply to normal database operations. File hashes detect changes relative to a trusted report and provide no signature or identity guarantee.

Report suspected problems privately to the project owner, with a minimal synthetic input, toolchain version and sanitized failure. There is no public security contact yet.

## Android preview

Android diagnostics are explicit CLI operations on disposable test AVDs. Use a trusted SDK, PATH, local ADB server and scrcpy installation. Serial filtering is a selection rule and cannot authenticate a device. Device logs, UI XML and screenshots contain raw data. Never capture private apps or customer sessions. Use a private output directory and exclude it from Git. The default runs directory is ignored. Subprocesses inherit the operator's environment and are not sandboxed.
