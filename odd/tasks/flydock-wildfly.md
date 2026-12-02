# FlyDock: WildFly prototype

Windows-first desktop prototype using Rust and egui.

## Specs

- S1: "Registrar tu instalación WildFly 32 y tu JDK 21, sin limitar la aplicación a esas versiones."
- S2: "Elegir `standalone.xml` y validar las rutas."
- S3: "mira por ahora solo parare el servidor en vscode, pero quiero tener una version ya funcionando"
- S4: "Ver la salida y el estado del servidor."
- S5: "Conservar el registro al cerrar y volver a abrir la aplicación."
- S6: "sin alterar los archivos del servidor"; "si al iniciarlo detecta que el puerto de administración ya está ocupado, no lanzará una segunda instancia ni finalizará un proceso sin identificarlo."
- S7: "Rust con egui (recomendado)"
- S8: "Project Manager    Asociar proyectos Maven a servidores."
- S9: "Build Manager    Compilar y limpiar proyectos."
- S10: "Deployment Manager    Desplegar, redesplegar y retirar aplicaciones WAR/EAR."
- S11: "Avisar y no reemplazar"

## Tasks

- T1 [S1, S2, S5, S7] Build application foundation and persistent server registration. Route: worker. Commit: pending.
- T2 [S3, S4, S6] Prepare launcher, logs and manual-stop prototype. Route: worker. Commit: pending.
- T3 [S1-S7] Verify integrated prototype and document usage. Route: verify. Commit: pending.
- T4 [S3, S6] Implement safe FlyDock stop later. Route: deferred. Commit: pending.
- T5 [S8, S9] Associate a Maven project and build it. Route: worker. Commit: pending.
- T6 [S8, S10] Deploy a selected WAR to WildFly. Route: worker. Commit: pending.

## Log

- L1: "este es un repo vacio, quiero que armemos la idea de un proyecto. necesito desarrollar con rust, una aplicacion de escritorio lo mas liviana posible imitando funciones especificas de jboss tools. necesito levantar servidores wildfly con deployments de maven." The user additionally provided detailed requirements and images in the original conversation.
- L2: "partamos con wildfly, es lo que mas uso"
- L3: "quiero que flydock mande, igual no tendre ambos corriendo"
- L4: The user accepted the first prototype and selected Windows first and Rust with egui.
- L5: Windows rustc and cargo 1.100.0, stable x86_64-pc-windows-msvc, observed in this session.
- L6: "mira por ahora solo parare el servidor en vscode, pero quiero tener una version ya funcionando"
- L7: "entiendo que esto levanta el servidor, pero en que momento utilizo mi proyecto?"
- L8: "dale continua con eso entonces"
- L9: "no ingreso a la consola, solo levanto el wildfly + el deploy y voy revisando logs"
- L10: "Avisar y no reemplazar"
- L11: "apunta a una version inicial, para empezar a probar"
