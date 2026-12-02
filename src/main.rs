use eframe::egui;
use flydock::lifecycle::{LifecycleController, LifecycleState};
use flydock::maven::{
    BuildAction, MavenSettings, MavenSettingsStore, default_maven_store_path,
    registered_server_identity, resolve_maven_tool, run_build, validate_project_directory,
    validate_war_file,
};
use flydock::registration::{Registration, RegistrationStore, default_store_path};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const TWO_COLUMN_MIN_WIDTH: f32 = 760.0;
const LIVE_LOG_REPAINT_INTERVAL: Duration = Duration::from_millis(100);

pub fn uses_two_columns(available_width: f32) -> bool {
    available_width >= TWO_COLUMN_MIN_WIDTH
}

pub fn should_follow_server_logs(auto_follow: bool) -> bool {
    auto_follow
}

pub fn live_log_repaint_interval(state: LifecycleState) -> Option<Duration> {
    match state {
        LifecycleState::Stopped => None,
        LifecycleState::Running | LifecycleState::Unknown => Some(LIVE_LOG_REPAINT_INTERVAL),
    }
}

struct BuildCompletion {
    message: String,
    containment_uncertain: bool,
}

struct FlyDockApp {
    wildfly_home: String,
    java_home: String,
    standalone_config: String,
    message: String,
    store: Option<RegistrationStore>,
    lifecycle: LifecycleController,
    maven_settings: MavenSettings,
    maven_store: Option<MavenSettingsStore>,
    build_receiver: Option<Receiver<BuildCompletion>>,
    build_running: bool,
    build_output: String,
    auto_follow_server_logs: bool,
    registered_server_identity: Option<String>,
}

impl FlyDockApp {
    fn new() -> Self {
        let mut app = Self {
            wildfly_home: String::new(),
            java_home: String::new(),
            standalone_config: String::new(),
            message: String::new(),
            store: default_store_path().ok().map(RegistrationStore::new),
            lifecycle: LifecycleController::default(),
            maven_settings: MavenSettings::default(),
            maven_store: default_maven_store_path().ok().map(MavenSettingsStore::new),
            build_receiver: None,
            build_running: false,
            build_output: String::new(),
            auto_follow_server_logs: true,
            registered_server_identity: None,
        };
        if let Some(store) = &app.store {
            match store.load() {
                Ok(Some(registration)) => app.set_registration(registration),
                Ok(None) => {}
                Err(error) => app.message = error.to_string(),
            }
        } else {
            app.message = "No se encontró una carpeta de datos de usuario".into();
        }
        if let Some(store) = &app.maven_store {
            match store.load() {
                Ok(Some(settings)) => app.maven_settings = settings,
                Ok(None) => {}
                Err(error) => app.message = error.to_string(),
            }
        }
        if let Some(notice) = app.maven_association_notice() {
            app.build_output = notice.into();
        }
        app
    }

    fn set_registration(&mut self, registration: Registration) {
        self.registered_server_identity = registered_server_identity(
            &registration.wildfly_home,
            &registration.java_home,
            &registration.standalone_config,
        )
        .ok();
        self.wildfly_home = registration.wildfly_home;
        self.java_home = registration.java_home;
        self.standalone_config = registration.standalone_config;
    }

    fn maven_association_notice(&self) -> Option<&'static str> {
        let Some(current) = self.registered_server_identity.as_deref() else {
            return Some("Guarde primero una instalación de servidor válida para asociar el proyecto Maven.");
        };
        if self.maven_settings.is_associated_with_server(current) {
            None
        } else if self.maven_settings.server_identity.is_none() && self.maven_settings.project_directory.is_empty() {
            Some("Seleccione un proyecto Maven válido y asígnelo explícitamente al servidor registrado.")
        } else if self.maven_settings.server_identity.is_none() {
            Some("Este proyecto Maven es una asociación antigua sin servidor; guárdelo explícitamente para asociarlo al servidor registrado.")
        } else {
            Some("El servidor registrado cambió; el proyecto conservado no se transferirá automáticamente. Guárdelo explícitamente para reasociarlo.")
        }
    }

    fn choose_folder(current: &str) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new();
        if !current.is_empty() {
            dialog = dialog.set_directory(current);
        }
        dialog.pick_folder()
    }

    fn choose_war(current: &str) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().add_filter("Web Archive", &["war"]);
        if !current.is_empty() {
            if let Some(parent) = std::path::Path::new(current).parent() {
                dialog = dialog.set_directory(parent);
            }
        }
        dialog.pick_file()
    }

    fn choose_config(current: &str) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().add_filter("WildFly standalone.xml", &["xml"]);
        if !current.is_empty() {
            if let Some(parent) = std::path::Path::new(current).parent() {
                dialog = dialog.set_directory(parent);
            }
        }
        dialog.pick_file()
    }

    fn start_build(&mut self, action: BuildAction, context: &egui::Context) {
        if self.build_running {
            return;
        }
        if let Some(notice) = self.maven_association_notice() {
            self.build_output = notice.into();
            return;
        }
        if self.registered_server_identity.is_none() {
            self.build_output = "Guarde primero una instalación de servidor válida para asociar el proyecto Maven.".into();
            return;
        }
        let project = PathBuf::from(&self.maven_settings.project_directory);
        let tool = match resolve_maven_tool(&project, &self.maven_settings.maven_executable) {
            Ok(tool) => tool,
            Err(error) => {
                self.build_output = error.to_string();
                return;
            }
        };
        if let Err(error) = validate_project_directory(&project) {
            self.build_output = error.to_string();
            return;
        }
        let Some(store) = &self.maven_store else {
            self.build_output = "No se encontró una carpeta de datos de usuario".into();
            return;
        };
        if let Err(error) = store.save(&self.maven_settings) {
            self.build_output = error.to_string();
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let action_name = action.argument().to_owned();
        let worker_action_name = action_name.clone();
        let context = context.clone();
        std::thread::spawn(move || {
            let result = run_build(&project, &tool, action, Duration::from_secs(600), 64 * 1024);
            let (message, containment_uncertain) = match result {
                Ok(result) => {
                    let status = match result.exit_code {
                        Some(0) => "completado (código de salida 0)".to_owned(),
                        Some(code) => format!("falló (código de salida {code})"),
                        None => "sin código de salida (terminación no convencional)".to_owned(),
                    };
                    (format!("Maven {worker_action_name}: {status}\n\n--- stdout ---\n{}\n--- stderr ---\n{}", result.stdout, result.stderr), false)
                }
                Err(error) => {
                    let containment_uncertain = error.containment_uncertain();
                    (format!("Maven {worker_action_name}: error: {error}"), containment_uncertain)
                }
            };
            let _ = sender.send(BuildCompletion { message, containment_uncertain });
            context.request_repaint();
        });
        self.build_receiver = Some(receiver);
        self.build_running = true;
        self.build_output = format!("Maven {action_name}: ejecutando…");
    }

    fn path_row(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut String,
        pick: impl FnOnce(&str) -> Option<PathBuf>,
    ) {
        ui.label(label);
        ui.horizontal(|ui| {
            ui.text_edit_singleline(value);
            if ui.button("Examinar…").clicked() {
                if let Some(path) = pick(value) {
                    *value = path.to_string_lossy().into_owned();
                }
            }
        });
    }
}

impl eframe::App for FlyDockApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(receiver) = &self.build_receiver {
            match receiver.try_recv() {
                Ok(completion) => {
                    self.build_output = completion.message;
                    if !completion.containment_uncertain {
                        self.build_running = false;
                    }
                    self.build_receiver = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.build_output = "La tarea Maven terminó sin devolver resultado; el estado de sus procesos es incierto y no se permitirán nuevas acciones".into();
                    self.build_running = true;
                    self.build_receiver = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        egui::CentralPanel::default().show(context, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("main_content_scroll")
                .show(ui, |ui| {
            ui.heading("FlyDock");
            ui.label("Registro local de WildFly y JDK");
            ui.separator();
            let available_width = ui.available_width();
            if uses_two_columns(available_width) {
                ui.columns(2, |columns| {
                    columns[0].vertical(|ui| {
                Self::path_row(
                ui,
                "Carpeta de instalación WildFly:",
                &mut self.wildfly_home,
                Self::choose_folder,
                );
                Self::path_row(
                ui,
                "Carpeta del JDK:",
                &mut self.java_home,
                Self::choose_folder,
                );
                Self::path_row(
                ui,
                "Configuración standalone.xml:",
                &mut self.standalone_config,
                Self::choose_config,
                );
                ui.add_space(8.0);
                if ui.button("Validar y guardar registro").clicked() {
                let registration = Registration {
                wildfly_home: self.wildfly_home.clone(),
                java_home: self.java_home.clone(),
                standalone_config: self.standalone_config.clone(),
                };
                match &self.store {
                Some(store) => match store.save(&registration) {
                Ok(()) => {
                self.registered_server_identity = registered_server_identity(
                &registration.wildfly_home,
                &registration.java_home,
                &registration.standalone_config,
                ).ok();
                self.message = "Registro guardado.".into();
                if let Some(notice) = self.maven_association_notice() {
                self.build_output = notice.into();
                }
                }
                Err(error) => self.message = error.to_string(),
                },
                None => self.message = "No se encontró una carpeta de datos de usuario".into(),
                }
                }
                ui.separator();
                let state = self.lifecycle.state();
                if let Some(interval) = live_log_repaint_interval(state) {
                    context.request_repaint_after(interval);
                }
                ui.horizontal(|ui| {
                ui.label(format!(
                "Estado del proceso lanzador (no verifica salud de WildFly): {}",
                state.label()
                ));
                let can_start = state == LifecycleState::Stopped;
                if ui
                .add_enabled(can_start, egui::Button::new("Iniciar WildFly"))
                .clicked()
                {
                let registration = Registration {
                wildfly_home: self.wildfly_home.clone(),
                java_home: self.java_home.clone(),
                standalone_config: self.standalone_config.clone(),
                };
                self.message = self
                .lifecycle
                .start(&registration)
                .err()
                .unwrap_or_else(|| "Solicitud de inicio enviada.".into());
                }
                ui.add_enabled(
                false,
                egui::Button::new("Detención graceful no disponible"),
                )
                .on_hover_text("FlyDock no puede verificar que el endpoint de administración pertenece al proceso iniciado.");
                });
                ui.label("Puerto de administración: resuelto desde standalone.xml");
                if let Some(error) = self.lifecycle.last_error() {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
                if !self.message.is_empty() {
                ui.add_space(6.0);
                ui.label(&self.message);
                }
                ui.separator();
                    });
                    columns[1].vertical(|ui| {
                ui.heading("Proyecto Maven");
                ui.label("Proyecto Maven único, asociado al servidor registrado. Un cambio de servidor requiere reasociación explícita.");
                if let Some(notice) = self.maven_association_notice() {
                ui.colored_label(egui::Color32::YELLOW, notice);
                }
                ui.label("Carpeta del proyecto:");
                ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.maven_settings.project_directory);
                if ui.button("Examinar proyecto…").clicked()
                && let Some(path) = Self::choose_folder(&self.maven_settings.project_directory)
                {
                self.maven_settings.project_directory = path.to_string_lossy().into_owned();
                }
                });
                ui.label("WAR seleccionado (opcional; debe existir dentro del proyecto asociado):");
                ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.maven_settings.selected_war);
                if ui.button("Seleccionar WAR…").clicked()
                && let Some(path) = Self::choose_war(&self.maven_settings.selected_war)
                {
                self.maven_settings.selected_war = path.to_string_lossy().into_owned();
                }
                });
                if !self.maven_settings.selected_war.is_empty() {
                match validate_war_file(
                PathBuf::from(&self.maven_settings.project_directory).as_path(),
                PathBuf::from(&self.maven_settings.selected_war).as_path(),
                ) {
                Ok(_) => { ui.label("WAR seleccionado válido para el proyecto asociado."); }
                Err(error) => { ui.colored_label(egui::Color32::LIGHT_RED, error.to_string()); }
                }
                }
                ui.label("La selección se conserva al guardar la asociación. El despliegue todavía no está habilitado; FlyDock no enviará el WAR a WildFly.");
                ui.label("Ejecutable Maven (vacío usa mvnw/mvnw.cmd del proyecto):");
                ui.text_edit_singleline(&mut self.maven_settings.maven_executable);
                ui.horizontal(|ui| {
                let association_current = self.maven_association_notice().is_none();
                if ui.add_enabled(!self.build_running && association_current, egui::Button::new("Package")).clicked() {
                self.start_build(BuildAction::Package, context);
                }
                if ui.add_enabled(!self.build_running && association_current, egui::Button::new("Clean")).clicked() {
                self.start_build(BuildAction::Clean, context);
                }
                let can_associate = self.registered_server_identity.is_some() && !self.build_running;
                if ui.add_enabled(can_associate, egui::Button::new("Guardar y asociar al servidor")).clicked() {
                let validation = validate_project_directory(PathBuf::from(&self.maven_settings.project_directory).as_path());
                self.message = match (&self.maven_store, self.registered_server_identity.clone(), validation) {
                (Some(store), Some(identity), Ok(_)) => {
                let mut settings = self.maven_settings.clone();
                settings.server_identity = Some(identity);
                match store.save(&settings) {
                Ok(()) => {
                self.maven_settings = settings;
                self.build_output.clear();
                "Proyecto guardado y asociado al servidor registrado.".into()
                }
                Err(error) => error.to_string(),
                }
                }
                (_, _, Err(error)) => error.to_string(),
                (None, _, _) => "No se encontró una carpeta de datos de usuario".into(),
                (_, None, _) => "Guarde primero una instalación de servidor válida".into(),
                };
                }
                });
                ui.separator();
                    });
                });
            } else {
                ui.vertical(|ui| {
                Self::path_row(
                ui,
                "Carpeta de instalación WildFly:",
                &mut self.wildfly_home,
                Self::choose_folder,
                );
                Self::path_row(
                ui,
                "Carpeta del JDK:",
                &mut self.java_home,
                Self::choose_folder,
                );
                Self::path_row(
                ui,
                "Configuración standalone.xml:",
                &mut self.standalone_config,
                Self::choose_config,
                );
                ui.add_space(8.0);
                if ui.button("Validar y guardar registro").clicked() {
                let registration = Registration {
                wildfly_home: self.wildfly_home.clone(),
                java_home: self.java_home.clone(),
                standalone_config: self.standalone_config.clone(),
                };
                match &self.store {
                Some(store) => match store.save(&registration) {
                Ok(()) => {
                self.registered_server_identity = registered_server_identity(
                &registration.wildfly_home,
                &registration.java_home,
                &registration.standalone_config,
                ).ok();
                self.message = "Registro guardado.".into();
                if let Some(notice) = self.maven_association_notice() {
                self.build_output = notice.into();
                }
                }
                Err(error) => self.message = error.to_string(),
                },
                None => self.message = "No se encontró una carpeta de datos de usuario".into(),
                }
                }
                ui.separator();
                let state = self.lifecycle.state();
                if let Some(interval) = live_log_repaint_interval(state) {
                    context.request_repaint_after(interval);
                }
                ui.horizontal(|ui| {
                ui.label(format!(
                "Estado del proceso lanzador (no verifica salud de WildFly): {}",
                state.label()
                ));
                let can_start = state == LifecycleState::Stopped;
                if ui
                .add_enabled(can_start, egui::Button::new("Iniciar WildFly"))
                .clicked()
                {
                let registration = Registration {
                wildfly_home: self.wildfly_home.clone(),
                java_home: self.java_home.clone(),
                standalone_config: self.standalone_config.clone(),
                };
                self.message = self
                .lifecycle
                .start(&registration)
                .err()
                .unwrap_or_else(|| "Solicitud de inicio enviada.".into());
                }
                ui.add_enabled(
                false,
                egui::Button::new("Detención graceful no disponible"),
                )
                .on_hover_text("FlyDock no puede verificar que el endpoint de administración pertenece al proceso iniciado.");
                });
                ui.label("Puerto de administración: resuelto desde standalone.xml");
                if let Some(error) = self.lifecycle.last_error() {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
                if !self.message.is_empty() {
                ui.add_space(6.0);
                ui.label(&self.message);
                }
                ui.separator();
                ui.heading("Proyecto Maven");
                ui.label("Proyecto Maven único, asociado al servidor registrado. Un cambio de servidor requiere reasociación explícita.");
                if let Some(notice) = self.maven_association_notice() {
                ui.colored_label(egui::Color32::YELLOW, notice);
                }
                ui.label("Carpeta del proyecto:");
                ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.maven_settings.project_directory);
                if ui.button("Examinar proyecto…").clicked()
                && let Some(path) = Self::choose_folder(&self.maven_settings.project_directory)
                {
                self.maven_settings.project_directory = path.to_string_lossy().into_owned();
                }
                });
                ui.label("WAR seleccionado (opcional; debe existir dentro del proyecto asociado):");
                ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.maven_settings.selected_war);
                if ui.button("Seleccionar WAR…").clicked()
                && let Some(path) = Self::choose_war(&self.maven_settings.selected_war)
                {
                self.maven_settings.selected_war = path.to_string_lossy().into_owned();
                }
                });
                if !self.maven_settings.selected_war.is_empty() {
                match validate_war_file(
                PathBuf::from(&self.maven_settings.project_directory).as_path(),
                PathBuf::from(&self.maven_settings.selected_war).as_path(),
                ) {
                Ok(_) => { ui.label("WAR seleccionado válido para el proyecto asociado."); }
                Err(error) => { ui.colored_label(egui::Color32::LIGHT_RED, error.to_string()); }
                }
                }
                ui.label("La selección se conserva al guardar la asociación. El despliegue todavía no está habilitado; FlyDock no enviará el WAR a WildFly.");
                ui.label("Ejecutable Maven (vacío usa mvnw/mvnw.cmd del proyecto):");
                ui.text_edit_singleline(&mut self.maven_settings.maven_executable);
                ui.horizontal(|ui| {
                let association_current = self.maven_association_notice().is_none();
                if ui.add_enabled(!self.build_running && association_current, egui::Button::new("Package")).clicked() {
                self.start_build(BuildAction::Package, context);
                }
                if ui.add_enabled(!self.build_running && association_current, egui::Button::new("Clean")).clicked() {
                self.start_build(BuildAction::Clean, context);
                }
                let can_associate = self.registered_server_identity.is_some() && !self.build_running;
                if ui.add_enabled(can_associate, egui::Button::new("Guardar y asociar al servidor")).clicked() {
                let validation = validate_project_directory(PathBuf::from(&self.maven_settings.project_directory).as_path());
                self.message = match (&self.maven_store, self.registered_server_identity.clone(), validation) {
                (Some(store), Some(identity), Ok(_)) => {
                let mut settings = self.maven_settings.clone();
                settings.server_identity = Some(identity);
                match store.save(&settings) {
                Ok(()) => {
                self.maven_settings = settings;
                self.build_output.clear();
                "Proyecto guardado y asociado al servidor registrado.".into()
                }
                Err(error) => error.to_string(),
                }
                }
                (_, _, Err(error)) => error.to_string(),
                (None, _, _) => "No se encontró una carpeta de datos de usuario".into(),
                (_, None, _) => "Guarde primero una instalación de servidor válida".into(),
                };
                }
                });
                ui.separator();
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Salida del servidor (últimos 64 KiB):");
                ui.checkbox(&mut self.auto_follow_server_logs, "Seguir salida nueva");
            });
            let logs = self.lifecycle.logs();
            egui::ScrollArea::vertical()
                .id_salt("server_log_scroll")
                .max_height(240.0)
                .stick_to_bottom(should_follow_server_logs(self.auto_follow_server_logs))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&logs).monospace()).wrap());
                });
            ui.separator();
            ui.label(if self.build_running { "Build en progreso…" } else { "Resultado de la última acción Maven:" });
            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                let mut output = self.build_output.clone();
                ui.add(egui::TextEdit::multiline(&mut output).code_editor().desired_width(f32::INFINITY).interactive(false));
            });
                });
        });
    }
}

fn main() -> eframe::Result<()> {
    eframe::run_native(
        "FlyDock",
        eframe::NativeOptions::default(),
        Box::new(|_creation_context| Ok(Box::new(FlyDockApp::new()))),
    )
}
