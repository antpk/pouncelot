use super::WindowManager;
use log::{info, warn};

impl WindowManager {
    /// Show the first-run welcome screen (started without a config file).
    pub fn show_welcome(&mut self) {
        self.welcome.open();
        // Task D2: the welcome page is the user doing something else: it
        // cancels the auto-control wish.
        self.cancel_auto_wish();
        // A modal opening invalidates any in-flight clipboard reply (D5).
        self.modal_session += 1;
        // K4: pre-warm the copy worker (see open_settings_panel).
        self.clipboard.prewarm_copy();
    }

    /// Whether the first-run welcome screen is showing.
    pub fn welcome_open(&self) -> bool {
        self.welcome.is_open()
    }

    /// Act on the welcome screen's button press from the frame just drawn.
    pub fn apply_welcome_action(&mut self, action: crate::welcome::WelcomeAction) {
        match action {
            crate::welcome::WelcomeAction::None => {}
            // Not while the first config is being written: its result
            // (restart or error) must still be handled by the open screen.
            crate::welcome::WelcomeAction::Skip if self.welcome_save_rx.is_some() => {}
            crate::welcome::WelcomeAction::Skip => {
                info!("Welcome screen skipped; running without a config file");
                self.welcome.close();
                // A modal closing invalidates any in-flight clipboard reply.
                self.modal_session += 1;
                // K2: the chord memory does not outlive the modal.
                self.consumed_chord_keys.clear();
            }
            crate::welcome::WelcomeAction::Start => self.begin_welcome_save(),
        }
    }

    /// Write the welcome screen's choices as the first config.yaml on a
    /// worker thread; a successful save restarts into the new config.
    fn begin_welcome_save(&mut self) {
        if self.welcome_save_rx.is_some() || !self.welcome.can_start() {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            self.welcome.on_save_result(Err("no config file path known".to_string()));
            return;
        };
        let config = self.welcome.build_config(&self.full_config);
        let errors = config.validate_all();
        if let Some(first) = errors.first() {
            self.welcome.on_save_result(Err(format!("{}: {}", first.path, first.message)));
            return;
        }
        let job = crate::config_save::SaveJob {
            path,
            config,
            // Fingerprint of the missing file: a config.yaml created in the
            // meantime (by hand) is a conflict, never silently overwritten.
            snapshot: self.current_snapshot(),
            overwrite: false,
            old_enabled: Vec::new(),
            active_feed: 0,
            // Same shared-fingerprint and state.yaml rules as begin_save.
            known: self.config_snapshot.clone(),
            write_state: self.state_saver.is_some(),
        };
        self.welcome.set_saving();
        self.welcome_save_rx = Some(crate::config_save::spawn_save(job));
        // K3: the save started — a paste in flight must not land while the
        // screen switches into its saving state.
        self.modal_session += 1;
        info!("Welcome screen: writing the first config");
    }

    /// Picker refresh and save result of the welcome screen. try_recv only;
    /// called every tick.
    /// Returns true when the screen needs redrawing.
    pub(super) fn poll_welcome(&mut self) -> bool {
        if !self.welcome.is_open() {
            return false;
        }
        let was_loading = self.welcome.is_loading();
        // The Incus VM list arrives on its own channel; a reply needs a
        // repaint just like a card-discovery reply does.
        let incus_arrived = self.welcome.poll();
        let mut redraw = was_loading && !self.welcome.is_loading();
        redraw |= incus_arrived;
        if let Some(rx) = &self.welcome_save_rx {
            let outcome = match rx.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(
                    crate::config_save::SaveOutcome::Failed("save worker stopped unexpectedly".to_string()),
                ),
            };
            if let Some(outcome) = outcome {
                self.welcome_save_rx = None;
                redraw = true;
                match outcome {
                    crate::config_save::SaveOutcome::Saved { .. } => {
                        info!("Welcome screen: config written; restarting into it");
                        self.welcome.on_save_result(Ok(()));
                        // K3: the app restarts into the new config —
                        // invalidate any paste still in flight.
                        self.modal_session += 1;
                        self.restart_now();
                    }
                    crate::config_save::SaveOutcome::Conflict => {
                        self.welcome.on_save_result(Err(
                            "a config.yaml appeared on disk meanwhile; restart Pouncelot to use it".to_string(),
                        ));
                    }
                    crate::config_save::SaveOutcome::Failed(message) => {
                        warn!("Welcome screen: save failed: {}", message);
                        self.welcome.on_save_result(Err(message));
                    }
                }
            }
        }
        if redraw {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        redraw
    }
}
