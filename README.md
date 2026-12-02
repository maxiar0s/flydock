# FlyDock

FlyDock is a Windows-first Rust/egui desktop prototype for registering a WildFly installation and JDK. It validates and persists a local registration and can start a server on Windows; stopping servers is not yet supported. FlyDock does not edit WildFly configuration files.

## Requirements

- Rust toolchain (stable)
- Windows is the primary target; other platforms can be used for development
- A WildFly installation and a JDK of your choice (the app does not restrict their versions)

## Run and build a Windows release

From PowerShell in the repository root, build an optimized Windows executable with the stable MSVC toolchain:

```powershell
cargo build --release
.\target\release\flydock.exe
```

The executable is `target\release\flydock.exe`. Install the Rust stable MSVC toolchain and the Visual Studio C++ Build Tools (MSVC linker and Windows SDK) if they are not already available. For a development run instead, use:

```powershell
cargo run
```

Use **Examinar…** to select the WildFly home, JDK home, and `standalone.xml`. **Validar y guardar registro** checks that both home paths are directories, that the JDK contains its platform Java executable, and that the selected `standalone.xml` is a file inside the selected WildFly home. The saved registration is stored as JSON under the current user's application data directory (`%APPDATA%\FlyDock\registrations.json` on Windows) and is loaded when FlyDock opens again.

## WildFly lifecycle

On Windows, use **Iniciar WildFly** to launch the registered `bin/standalone.bat` with the selected `standalone.xml` and JDK. FlyDock resolves the effective management HTTP port from the selected configuration, including numeric socket-binding offsets and supported `JAVA_OPTS` overrides. If it cannot resolve the port, or Windows cannot confirm that the port is free, startup is refused. The Windows listener check queries all local addresses, including loopback-only listeners. FlyDock never terminates the process occupying that port. The GUI state is explicitly only the tracked launcher (`cmd.exe`) process state; it does not verify that the WildFly JVM is healthy, ready, or still serving requests. An indeterminate launcher state prevents another launch.

**Stop is not supported yet.** FlyDock neither sends a shutdown request nor kills a process. Do not assume VS Code can stop a server started by FlyDock: that behavior has not been verified. If you want to stop a server from VS Code for now, launch it from a VS Code terminal/task that VS Code itself owns, and use that terminal/task's normal stop control. The disabled FlyDock control explains this limitation. FlyDock never force-kills a process or sends a shutdown request to an unverified server.

The application displays a rolling, bounded tail of up to 64 KiB from the launched process's stdout/stderr in its own scrollable server-log area. **Seguir salida nueva** is enabled by default; turn it off to scroll back through retained output without new lines pulling the view to the bottom. While the launcher is running, FlyDock requests periodic UI repaints so arriving log lines appear without requiring another interaction. The WildFly and Maven control sections sit side by side in wide windows and stack vertically in narrow windows. The server log and Maven build result are displayed in separate full-width panels below both control sections. Logs are an in-memory view and are not retained when the application closes. WildFly's own log files are not edited. The lifecycle controls are Windows-only; elsewhere they report that limitation.

## Maven project and build

**Proyecto Maven** associates one project directory with the currently registered server identity (canonical WildFly home, JDK home, and standalone configuration paths). This identity is stored in a separate Maven settings file (`%APPDATA%\FlyDock\maven.json` on Windows); the server registration format and `registrations.json` are unchanged. Changing the registered server blocks Maven actions rather than transferring the project. Use **Guardar y asociar al servidor** to explicitly re-associate the preserved project and Maven executable with the new server. Older global Maven settings load without data loss but have no server identity; builds remain disabled until you explicitly associate them. The project must contain a readable, well-formed XML `pom.xml` whose root is `<project>`.

Enter the path to a Maven executable, or leave it empty to use the project's `mvnw.cmd` on Windows (`mvnw` on other platforms). The project association and well-formed `<project>` root in `pom.xml` are validated before any command can run. You may explicitly select a WAR file for the associated project; FlyDock validates that it exists, is a file with a `.war` extension, and is inside that project, then preserves the choice in the Maven settings when you save the association. The offline deployment-plan layer revalidates the selected WAR and can produce a target-independent WildFly CLI `deploy` command only when its filename and complete path use a conservative unquoted-safe character set. It never adds `--force`, so it does not request replacement; an existing deployment conflict is left for WildFly CLI to reject. **Deployment is not enabled yet**: FlyDock does not launch the CLI, connect to WildFly, or modify WildFly for deployment. No enabled Deploy control is provided until endpoint identity and authentication can be established. **Package** runs Maven's `package` goal and **Clean** runs `clean` on a background worker. Maven's normal test lifecycle is not skipped or disabled. Output is captured separately for stdout and stderr, monitored against a 16 MiB capture ceiling per stream, and displayed as bounded 64 KiB tails in the UI.

On Windows, FlyDock creates the launcher suspended, assigns it to a private Job Object, confirms membership, and only then resumes it. The job handle is retained while running; timeout/output-limit cleanup terminates the owned Job Object and waits for its active-process count to reach zero before allowing another build. If membership, termination, or completion cannot be confirmed, FlyDock reports the failure and keeps further Maven actions disabled for the application session. On non-Windows systems, timeout cleanup uses the launched process group. FlyDock does not deploy packages or otherwise interact with WildFly from these controls. Use isolated fixture projects/executables for verification; do not run builds on a real user project.

No Docker commands are used.

FlyDock reads the selected paths and writes its registration in its own user data directory. It does not modify server configuration files. Port expressions that cannot be resolved safely cause startup to fail closed; only numeric values and supported numeric defaults/overrides are accepted.
