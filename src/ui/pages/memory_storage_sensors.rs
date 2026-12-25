//! Memory, motherboard, storage and sensor pages.
//!
//! Rendering only; data comes from the collectors through the application
//! state.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn page_memory(&self, theme: &Theme) -> impl IntoElement {
        let memory = &self.snapshot.memory;
        let percent = self.memory_percent();
        let rows = vec![
            ("memory.total", self.size_text(memory.total_bytes), false),
            (
                "memory.available",
                bytes_text(theme, memory.available_bytes),
                false,
            ),
            ("memory.used", bytes_text(theme, memory.used_bytes), false),
            ("memory.free", bytes_text(theme, memory.free_bytes), false),
            (
                "memory.cached",
                bytes_text(theme, memory.cached_bytes),
                false,
            ),
            (
                "memory.buffers",
                bytes_text(theme, memory.buffers_bytes),
                false,
            ),
            (
                "memory.shared",
                bytes_text(theme, memory.shared_bytes),
                false,
            ),
            (
                "memory.reclaimable",
                bytes_text(theme, memory.reclaimable_bytes),
                false,
            ),
            (
                "memory.swap_total",
                self.size_text(memory.swap_total_bytes),
                false,
            ),
            (
                "memory.swap_used",
                bytes_text(theme, memory.swap_used_bytes),
                false,
            ),
            (
                "memory.swap_activity",
                format!(
                    "{} {} · {} {}",
                    self.tr("word.in"),
                    rate_text(theme, memory.swap_in_bytes_per_sec),
                    self.tr("word.out"),
                    rate_text(theme, memory.swap_out_bytes_per_sec)
                ),
                true,
            ),
            (
                "memory.pressure_some",
                memory
                    .pressure_some_avg10
                    .map(|v| format!("{v:.2} %"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "memory.pressure_full",
                memory
                    .pressure_full_avg10
                    .map(|v| format!("{v:.2} %"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "memory.anonymous",
                bytes_text(theme, memory.anonymous_bytes),
                false,
            ),
            ("memory.slab", bytes_text(theme, memory.slab_bytes), false),
            (
                "memory.hugepages",
                format!(
                    "{} / {} {} · {}",
                    memory
                        .hugepages_total
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    memory
                        .hugepages_free
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    self.tr("word.free"),
                    bytes_text(theme, memory.hugepage_size_bytes)
                ),
                true,
            ),
            (
                "memory.faults",
                format!(
                    "{} / {}",
                    memory
                        .minor_faults_per_sec
                        .map(|v| format!("{v:.0}"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    memory
                        .major_faults_per_sec
                        .map(|v| format!("{v:.1}"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into())
                ),
                true,
            ),
            (
                "memory.zswap",
                memory
                    .zswap_enabled
                    .map(|enabled| if enabled { "enabled" } else { "disabled" })
                    .unwrap_or(self.tr("value.unavailable"))
                    .to_string(),
                false,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.memory"),
                self.tr("memory.available_definition"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(section_title(theme, self.tr("memory.physical_title")))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(percent_text(theme, percent)),
                            ),
                    )
                    .child(bar(theme, percent.map(|v| v / 100.0), theme.chart_memory))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(section_title(theme, self.tr("memory.swap_title")))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(percent_text(theme, self.swap_percent())),
                            ),
                    )
                    .child(bar(
                        theme,
                        self.swap_percent().map(|v| v / 100.0),
                        theme.warning,
                    )),
            )
            .child(self.kv_panel(theme, "memory.total", rows))
            .child(self.panel_with(theme, "memory.zram", None, {
                let mut list = div().flex().flex_col();
                if memory.zram_devices.is_empty() {
                    list = list.child(empty_state(theme, self.tr("common.unsupported")));
                }
                for device in &memory.zram_devices {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .w(px(80.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.accent)
                                    .child(device.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "{} {}",
                                        self.tr("word.disk"),
                                        bytes_text(theme, device.disksize_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "{} {}",
                                        self.tr("word.orig"),
                                        bytes_text(theme, device.original_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "{} {}",
                                        self.tr("word.compr"),
                                        bytes_text(theme, device.compressed_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(format!(
                                        "{} {}",
                                        self.tr("word.mem"),
                                        bytes_text(theme, device.memory_used_bytes)
                                    )),
                            ),
                    );
                }
                list
            }))
            .child(self.panel_with(theme, "memory.numa", None, {
                let mut list = div().flex().flex_col();
                if memory.numa_nodes.is_empty() {
                    list = list.child(empty_state(theme, self.tr("common.unsupported")));
                }
                for node in &memory.numa_nodes {
                    list =
                        list.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_4()
                                .py_1()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .w(px(80.0))
                                        .font_family(theme.mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.accent)
                                        .child(format!("node{}", node.node)),
                                )
                                .child(div().text_size(px(10.5)).text_color(theme.text).child(
                                    format!(
                                        "{} {}",
                                        bytes_text(theme, Some(node.total_bytes)),
                                        self.tr("word.total")
                                    ),
                                ))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(format!(
                                            "{} {}",
                                            bytes_text(theme, Some(node.free_bytes)),
                                            self.tr("word.free")
                                        )),
                                ),
                        );
                }
                list
            }))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("memory.swap_note")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("memory.pressure_definition")),
            )
    }

    // ------------------------------------------------------------- Motherboard

    pub(crate) fn page_motherboard(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dmi = &self.inventory.dmi;
        let rows = vec![
            (
                "system.manufacturer",
                dmi.system_vendor
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.model",
                dmi.system_model
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.board",
                dmi.board_name
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.board_version",
                dmi.board_version
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.bios",
                dmi.bios_vendor
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.firmware_version",
                dmi.bios_version
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "system.firmware_date",
                dmi.bios_date
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "system.boot_mode",
                dmi.boot_mode
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.motherboard"),
                self.tr("motherboard.subtitle"),
            ))
            .child(self.kv_panel(theme, "system.board", rows))
            .child(self.panel_with(theme, "nav.graphics", None, {
                let mut list = div().flex().flex_col();
                for gpu in &self.inventory.gpus {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.accent)
                                    .child(gpu.id.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(gpu.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(gpu.driver.clone().unwrap_or_else(|| {
                                        self.tr("gpu.driver_unavailable").into()
                                    })),
                            ),
                    );
                }
                list
            }))
            .child(self.device_inventory_panel(theme, cx))
    }

    pub(crate) fn device_inventory_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pci_rows = flatten_pci(&self.inventory.pci_devices);
        let usb_rows = flatten_usb(&self.inventory.usb_devices);
        let mut pci = div().flex().flex_col();
        if pci_rows.is_empty() {
            pci = pci.child(empty_state(theme, self.tr("pci.none")));
        }
        for (depth, device) in pci_rows.iter().take(80) {
            pci = pci.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .pl(px(14.0 * *depth as f32))
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(device.address.clone()),
                    )
                    .child(
                        div()
                            .w(px(190.0))
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(device.class_name.clone()),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .min_w_0()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(device.driver.clone().unwrap_or_else(|| "no driver".into())),
                    )
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(format!("{:04x}:{:04x}", device.vendor_id, device.device_id)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(device.current_link_speed.clone().unwrap_or_default()),
                    ),
            );
        }
        let mut usb = div().flex().flex_col();
        if usb_rows.is_empty() {
            usb = usb.child(empty_state(theme, self.tr("usb.none")));
        }
        for (depth, device) in usb_rows.iter().take(80) {
            usb = usb.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .pl(px(14.0 * *depth as f32))
                    .child(
                        div()
                            .w(px(80.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(device.topology.clone()),
                    )
                    .child(
                        div()
                            .w(px(190.0))
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(
                                device
                                    .product
                                    .clone()
                                    .unwrap_or_else(|| device.class_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .min_w_0()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(device.manufacturer.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{:04x}:{:04x}",
                                device.vendor_id.unwrap_or(0),
                                device.product_id.unwrap_or(0)
                            )),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(
                                device
                                    .speed_mbps
                                    .map(|speed| format!("{speed:.0} Mb/s"))
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(device.driver.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(
                                device
                                    .max_power_ma
                                    .map(|power| format!("{power} mA"))
                                    .unwrap_or_default(),
                            ),
                    ),
            );
        }
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(card_header(
                        theme,
                        "pci.title",
                        Some(format!(
                            "{} PCI · {} USB",
                            self.inventory.pci_devices.len(),
                            self.inventory.usb_devices.len()
                        )),
                    ))
                    .child(action_button(
                        theme,
                        self.tr("common.refresh"),
                        cx.listener(|app, _, _, cx| {
                            app.refresh_inventory();
                            cx.notify();
                        }),
                    )),
            )
            .child(pci)
            .child(
                div()
                    .mt_2()
                    .child(section_title(theme, self.tr("usb.title"))),
            )
            .child(usb)
            .child(
                div()
                    .mt_2()
                    .child(section_title(theme, self.tr("storage.controllers"))),
            )
            .child({
                let mut rows = div().flex().flex_col();
                if self.inventory.storage_controllers.is_empty() {
                    rows = rows.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(self.tr("common.unavailable")),
                    );
                }
                for controller in self.inventory.storage_controllers.iter().take(12) {
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .w(px(80.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.accent)
                                    .child(controller.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(70.0))
                                    .text_size(px(9.5))
                                    .text_color(theme.text_faint)
                                    .child(controller.kind.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(10.0))
                                    .text_color(theme.text)
                                    .text_ellipsis()
                                    .child(
                                        controller
                                            .model
                                            .clone()
                                            .or_else(|| controller.driver.clone())
                                            .unwrap_or_default(),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(90.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child(controller.firmware.clone().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .w(px(110.0))
                                    .text_size(px(9.5))
                                    .text_color(theme.text_faint)
                                    .child(controller.speed.clone().unwrap_or_default()),
                            )
                            .child(availability_badge(theme, controller.availability)),
                    );
                }
                rows
            })
            .child(
                div()
                    .mt_2()
                    .child(section_title(theme, self.tr("memory.devices"))),
            )
            .child({
                let mut rows = div().flex().flex_col();
                if self.inventory.memory_devices.devices.is_empty() {
                    rows = rows.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} ({})",
                                self.tr("common.unavailable"),
                                self.inventory.memory_devices.availability
                            )),
                    );
                }
                for device in self.inventory.memory_devices.devices.iter().take(16) {
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .w(px(110.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.accent)
                                    .child(device.slot.clone().unwrap_or_else(|| "slot?".into())),
                            )
                            .child(
                                div()
                                    .w(px(90.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text)
                                    .child(
                                        device
                                            .size_bytes
                                            .map(|v| Unit::Bytes.format(v as f64))
                                            .unwrap_or_else(|| self.tr("value.unavailable").into()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(80.0))
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child(device.memory_type.clone().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .w(px(70.0))
                                    .text_size(px(9.5))
                                    .text_color(theme.text_faint)
                                    .child(device.form_factor.clone().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .w(px(90.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(9.5))
                                    .text_color(theme.text_faint)
                                    .child(
                                        device
                                            .speed_mt_s
                                            .map(|v| format!("{v} MT/s"))
                                            .unwrap_or_default(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .text_ellipsis()
                                    .child(device.manufacturer.clone().unwrap_or_default()),
                            )
                            .child(availability_badge(theme, device.availability)),
                    );
                }
                rows
            })
    }

    // ----------------------------------------------------------------- Storage

    pub(crate) fn page_storage(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_4();
        let physical: Vec<_> = self
            .inventory
            .disks
            .iter()
            .filter(|disk| {
                matches!(
                    disk.kind,
                    DiskKind::Physical | DiskKind::DeviceMapper | DiskKind::SoftwareRaid
                )
            })
            .take(16)
            .collect();
        if physical.is_empty() {
            list = list.child(empty_state(theme, self.tr("storage.no_devices")));
        }
        for disk in physical {
            let activity = self
                .snapshot
                .disks
                .iter()
                .find(|sample| sample.name == disk.name);
            let mounts = disk
                .filesystems
                .iter()
                .map(|filesystem| {
                    format!(
                        "{} ({})",
                        filesystem.mount_point,
                        filesystem.fs_type.clone().unwrap_or_else(|| "?".into())
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let rows = vec![
                (
                    "storage.model",
                    disk.model
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    false,
                ),
                (
                    "storage.transport",
                    disk.transport
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "storage.capacity",
                    bytes_text(theme, disk.size_bytes),
                    false,
                ),
                (
                    "storage.block_size",
                    format!(
                        "{} {} · {} {}",
                        self.tr("word.logical"),
                        disk.logical_block_size
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into()),
                        self.tr("word.physical"),
                        disk.physical_block_size
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into())
                    ),
                    true,
                ),
                (
                    "storage.rotational",
                    disk.rotational
                        .map(|v| {
                            if v {
                                "storage.hard_disk"
                            } else {
                                "storage.solid_state"
                            }
                        })
                        .map(|key| self.tr(key).to_string())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    false,
                ),
                (
                    "storage.read_only",
                    disk.read_only
                        .map(|v| {
                            if v {
                                "yes".to_string()
                            } else {
                                "no".to_string()
                            }
                        })
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    false,
                ),
                (
                    "storage.read",
                    rate_text(theme, activity.and_then(|a| a.read_bytes_per_sec)),
                    true,
                ),
                (
                    "storage.write",
                    rate_text(theme, activity.and_then(|a| a.write_bytes_per_sec)),
                    true,
                ),
                (
                    "storage.iops",
                    format!(
                        "{} / {}",
                        activity
                            .and_then(|a| a.read_iops)
                            .map(|v| format!("{v:.0}"))
                            .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        activity
                            .and_then(|a| a.write_iops)
                            .map(|v| format!("{v:.0}"))
                            .unwrap_or_else(|| self.tr("value.unavailable").into())
                    ),
                    true,
                ),
                (
                    "storage.latency",
                    activity
                        .and_then(|a| a.average_latency_ms)
                        .map(|v| format!("{v:.2} ms"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "storage.queue_depth",
                    activity
                        .and_then(|a| a.queue_depth)
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "storage.mounts",
                    if mounts.is_empty() {
                        "unmounted".into()
                    } else {
                        mounts
                    },
                    false,
                ),
            ];
            let utilization = activity.and_then(|a| a.utilization_percent);
            list = list.child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(disk.name.clone()),
                                    )
                                    .child(badge(theme, format!("{:?}", disk.kind), theme.accent)),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(disk.firmware.clone().unwrap_or_default()),
                            ),
                    )
                    .child(bar(theme, utilization.map(|v| v / 100.0), theme.chart_disk))
                    .child(self.kv_panel_inner(theme, rows)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.storage"),
                self.tr("storage.activity_note"),
            ))
            .child(self.storage_health_panel(theme, cx))
            .child(list)
    }

    // ----------------------------------------------------------------- Sensors

    pub(crate) fn page_sensors(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.view.visible_sensors(&self.snapshot.sensors);
        let favorites_only = self.view.favorites_only;
        let show_hidden = self.view.show_hidden;
        let sort = self.view.sensor_sort;

        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(chip(
                theme,
                self.tr("sensors.favorites_only"),
                favorites_only,
                cx.listener(|app, _, _, cx| {
                    app.view.favorites_only = !app.view.favorites_only;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("sensors.show_hidden"),
                show_hidden,
                cx.listener(|app, _, _, cx| {
                    app.view.show_hidden = !app.view.show_hidden;
                    cx.notify();
                }),
            ))
            .child(div().w(px(8.0)))
            .child(chip(
                theme,
                self.tr("chip.sensor_chip"),
                sort == SensorSort::Chip,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Chip;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("chip.label"),
                sort == SensorSort::Label,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Label;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("chip.type"),
                sort == SensorSort::Category,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Category;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("chip.value"),
                sort == SensorSort::Value,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Value;
                    cx.notify();
                }),
            ))
            .child(div().w(px(8.0)))
            .child(tagged_chip(
                theme,
                self.tr("sensors.expand_all"),
                "sensors-expand-all",
                false,
                cx.listener(|app, _, _, cx| {
                    app.expand_all_sensor_groups();
                    cx.notify();
                }),
            ))
            .child(tagged_chip(
                theme,
                self.tr("sensors.collapse_all"),
                "sensors-collapse-all",
                false,
                cx.listener(|app, _, _, cx| {
                    app.collapse_all_sensor_groups();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("sensors.reset_statistics"),
                false,
                cx.listener(|app, _, _, cx| {
                    app.reset_sensor_stats();
                    cx.notify();
                }),
            ));

        let summaries = hardwarescope::ui_state::sensor_source_summary(
            &self.snapshot.sensors,
            hardwarescope::model::unix_millis(),
            self.settings.sampling_interval_ms.saturating_mul(3),
        );
        let mut discovery = div().flex().flex_col().gap_1();
        for entry in &summaries {
            let chip_name = entry.chip.clone();
            let active = self.view.sensor_chip_filter.as_deref() == Some(entry.chip.as_str());
            let age = entry
                .last_update_ms
                .map(|at| hardwarescope::model::unix_millis().saturating_sub(at) / 1000)
                .map(|seconds| format!("{seconds}s"))
                .unwrap_or_else(|| "n/a".to_string());
            discovery = discovery.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_0p5()
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(
                        div()
                            .w(px(180.0))
                            .min_w_0()
                            .text_ellipsis()
                            .text_color(theme.text_muted)
                            .child(entry.chip.clone()),
                    )
                    .child(div().w(px(90.0)).child(format!(
                        "{} {}",
                        entry.sensors,
                        self.tr("sensors.count.sensors")
                    )))
                    .child(div().w(px(90.0)).child(format!(
                        "{} {}",
                        entry.available,
                        self.tr("sensors.count.available")
                    )))
                    .child(
                        div()
                            .w(px(70.0))
                            .child(format!("{} {age}", self.tr("sensors.count.age"))),
                    )
                    .child(div().w(px(90.0)).child(if entry.fresh {
                        self.tr("sensors.fresh")
                    } else {
                        self.tr("sensors.stale_unsampled")
                    }))
                    .child(div().w(px(70.0)).child(format!(
                        "{} {}",
                        entry.sources,
                        self.tr("sensors.count.sources")
                    )))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.filter"),
                        format!("chip-filter-{chip_name}"),
                        active,
                        cx.listener(move |app, _, _, cx| {
                            let current = app.view.sensor_chip_filter.clone();
                            app.view.sensor_chip_filter =
                                if current.as_deref() == Some(chip_name.as_str()) {
                                    None
                                } else {
                                    Some(chip_name.clone())
                                };
                            cx.notify();
                        }),
                    )),
            );
        }
        if self.view.sensor_chip_filter.is_some() {
            discovery = discovery.child(tagged_chip(
                theme,
                self.tr("chip.clear_filter"),
                "chip-filter-clear",
                true,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_chip_filter = None;
                    cx.notify();
                }),
            ));
        }
        let discovery_panel = panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_title(theme, self.tr("sensors.discovery")))
            .child(discovery);

        let mut table = div().flex().flex_col().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border_strong)
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(div().w(px(12.0)))
                .child(div().w(px(190.0)).child(self.tr("sensors.sensor")))
                .child(div().w(px(110.0)).child(self.tr("sensors.chip")))
                .child(div().w(px(86.0)).child(self.tr("common.current")))
                .child(div().w(px(110.0)).child(self.tr("common.status")))
                .child(div().flex_1().child(format!(
                    "{} / {} / {}",
                    self.tr("common.min"),
                    self.tr("common.max"),
                    self.tr("common.avg")
                )))
                .child(div().w(px(50.0))),
        );
        if visible.is_empty() {
            let key = match self.view.sensor_empty_kind(&self.snapshot.sensors) {
                hardwarescope::ui_state::EmptyKind::NoMatches => "sensors.no_matches",
                _ => "sensors.no_sensors",
            };
            table = table.child(empty_state(theme, self.tr(key)));
        }
        let mut groups: Vec<(String, Vec<&SensorReading>)> = Vec::new();
        for sensor in visible.iter().take(400) {
            match groups.iter_mut().find(|(chip, _)| chip == &sensor.chip) {
                Some((_, list)) => list.push(sensor),
                None => groups.push((sensor.chip.clone(), vec![sensor])),
            }
        }
        for (chip, list) in groups {
            let collapsed = self.settings.collapsed_sensor_groups.contains(&chip);
            let group_chip = chip.clone();
            table =
                table.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_2()
                        .mt_2()
                        .border_b_1()
                        .border_color(theme.border_strong)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent)
                                .child(chip.clone()),
                        )
                        .child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                            format!("{} {}", list.len(), self.tr("sensors.count.sensors")),
                        ))
                        .child(div().flex_1())
                        .child(tagged_chip(
                            theme,
                            if collapsed {
                                self.tr("chip.expand")
                            } else {
                                self.tr("chip.collapse")
                            },
                            format!("group-{chip}"),
                            collapsed,
                            cx.listener(move |app, _, _, cx| {
                                app.toggle_sensor_group(&group_chip);
                                cx.notify();
                            }),
                        )),
                );
            if !collapsed {
                for sensor in list {
                    table = table.child(self.sensor_row(theme, sensor, cx));
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(
                theme,
                self.tr("nav.sensors"),
                self.tr("sensors.subtitle"),
            ))
            .child(toolbar)
            .child(discovery_panel)
            .when_some(self.view.selected_sensor.clone(), |this, id| {
                this.child(self.sensor_inspector(&id, theme, cx))
            })
            .child(panel(theme).px_4().py_2().child(table))
    }

    pub(crate) fn sensor_inspector(
        &self,
        id: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(sensor) = self.snapshot.sensors.iter().find(|sensor| sensor.id == id) else {
            return panel(theme)
                .p_4()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(self.tr("sensors.selected_missing"))
                .into_any_element();
        };
        let stats = self.sensor_stats.get(id);
        let favorite = self.view.sensor_is_favorite(sensor);
        let hidden = self.view.sensor_is_hidden(sensor);
        let mapping = hardwarescope::ui_state::alert_metric_for_sensor(sensor);
        let matching_alerts: Vec<&AlertRule> = mapping
            .map(|metric| {
                self.settings
                    .alerts
                    .iter()
                    .filter(|rule| rule.metric == metric)
                    .collect()
            })
            .unwrap_or_default();
        let age = hardwarescope::model::unix_millis().saturating_sub(sensor.timestamp_ms) / 1000;
        let sensor_favorite = sensor.clone();
        let sensor_hidden = sensor.clone();
        let reset_id = sensor.id.clone();
        let copy_id = sensor.id.clone();
        let alert_id = sensor.id.clone();

        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(sensor.label.clone()),
                            )
                            .child(badge(theme, sensor.chip.clone(), theme.accent))
                            .child(availability_badge(theme, sensor.availability)),
                    )
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.close"),
                        "inspect-close",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.close_sensor_inspector();
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.favorite"),
                        "inspect-fav",
                        favorite,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_favorite_sensor(&sensor_favorite);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.hide"),
                        "inspect-hide",
                        hidden,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_hidden_sensor(&sensor_hidden);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.reset_stats"),
                        "inspect-reset",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.reset_sensor_history(&reset_id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.copy"),
                        "inspect-copy",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.copy_sensor_info(&copy_id, cx);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.create_alert"),
                        "inspect-alert",
                        mapping.is_some(),
                        cx.listener(move |app, _, _, cx| {
                            app.create_alert_for_sensor(&alert_id);
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_6()
                    .child(kv(
                        theme,
                        self.tr("common.device"),
                        sensor.device.clone().unwrap_or_else(|| sensor.chip.clone()),
                        false,
                    ))
                    .child(kv(
                        theme,
                        self.tr("sensors.source"),
                        sensor.source.clone(),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.unit"),
                        sensor.unit.symbol().to_string(),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.current"),
                        sensor
                            .value
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| sensor.availability.as_str().to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.min"),
                        stats
                            .and_then(|stats| stats.min)
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.max"),
                        stats
                            .and_then(|stats| stats.max)
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.avg"),
                        stats
                            .and_then(|stats| stats.average())
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("sensors.last_update"),
                        format!("{age}{}", self.tr("word.seconds_ago")),
                        true,
                    )),
            )
            .child(multi_line_chart(
                theme,
                vec![(self.series(id), theme.accent)],
                120.0,
            ))
            .when(!matching_alerts.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_title(theme, self.tr("sensors.existing_alerts")))
                        .children(matching_alerts.into_iter().map(|rule| {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "{}: {:.1} {}",
                                    self.tr(rule.metric.label_key()),
                                    rule.threshold,
                                    rule.metric.unit().symbol()
                                ))
                                .child(availability_badge(
                                    theme,
                                    if rule.enabled {
                                        Availability::Available
                                    } else {
                                        Availability::Disabled
                                    },
                                ))
                        })),
                )
            })
            .into_any_element()
    }

    pub(crate) fn sensor_row(
        &self,
        theme: &Theme,
        sensor: &SensorReading,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let stats = self.sensor_stats.get(&sensor.id);
        let favorite = self.view.sensor_is_favorite(sensor);
        let hidden = self.view.sensor_is_hidden(sensor);
        let sensor_favorite = sensor.clone();
        let sensor_hidden = sensor.clone();
        let format_stat = |value: Option<f64>| {
            value
                .map(|value| sensor.unit.format(value))
                .unwrap_or_default()
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id(SharedString::from(format!("fav-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("fav-{id}")
                    })
                    .size(px(10.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if favorite {
                        theme.accent
                    } else {
                        theme.surface_alt
                    })
                    .border_1()
                    .border_color(theme.border_strong)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.toggle_favorite_sensor(&sensor_favorite);
                        cx.notify();
                    })),
            )
            .child({
                let inspect_id = sensor.id.clone();
                div()
                    .id(SharedString::from(format!("inspect-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("inspect-{id}")
                    })
                    .w(px(190.0))
                    .min_w_0()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(if hidden { theme.text_faint } else { theme.text })
                    .text_ellipsis()
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.inspect_sensor(inspect_id.clone());
                        cx.notify();
                    }))
                    .child(sensor.label.clone())
            })
            .child(
                div()
                    .w(px(110.0))
                    .min_w_0()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .text_ellipsis()
                    .child(sensor.chip.clone()),
            )
            .child(
                div()
                    .w(px(86.0))
                    .font_family(theme.mono_font.clone())
                    .text_size(px(11.0))
                    .text_color(theme.text)
                    .child(
                        sensor
                            .value
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_default(),
                    ),
            )
            .child(
                div()
                    .w(px(110.0))
                    .child(availability_badge(theme, sensor.availability)),
            )
            .child(
                div()
                    .flex_1()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(format!(
                        "{} / {} / {}",
                        format_stat(stats.and_then(|stats| stats.min)),
                        format_stat(stats.and_then(|stats| stats.max)),
                        format_stat(stats.and_then(|stats| stats.average()))
                    )),
            )
            .child(
                div()
                    .id(SharedString::from(format!("hide-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("hide-{id}")
                    })
                    .w(px(50.0))
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .cursor_pointer()
                    .text_color(if hidden {
                        theme.warning
                    } else {
                        theme.text_faint
                    })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.toggle_hidden_sensor(&sensor_hidden);
                        cx.notify();
                    }))
                    .child(if hidden {
                        self.tr("chip.show")
                    } else {
                        self.tr("chip.hide")
                    }),
            )
    }

    // ------------------------------------------------------------------- Power
}
