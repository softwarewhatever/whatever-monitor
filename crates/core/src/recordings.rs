//! How each snapshot type is recorded.

use std::time::Duration;

use crate::{
    AdapterKind, AdapterTraffic, AppInfo, AppListSnapshot, Battery, BatteryState, Chassis,
    CollectorFailures, CompressedMemory, ContainerInfo, ContainerState, CoreClock, CoreHistory,
    CoreUsage, CpuCache, CpuHistory, CpuInfo, CpuSensors, CpuSnapshot, CpuUsage, Decoder, Disk,
    DiskActivity, DiskConnection, DiskHistory, DiskInfo, DiskKind, DiskSnapshot, DiskTraffic,
    Display, DockerSnapshot, DockerStatus, Encoder, ExternalSourcesSnapshot, Failure, FailureCause,
    FirmwareInfo, Gpu, GpuClocks, GpuEngines, GpuHistory, GpuInfo, GpuMemory, GpuReadings,
    GpuSnapshot, History, ImageInfo, KeeperStatus, Lines, LiveApp, LiveContainer, LiveImage,
    LiveProcess, LoadAverage, LoadFailureSnapshot, LongCharts, Measured, MemoryDetails,
    MemoryHistory, MemoryInfo, MemoryModule, MemoryRates, MemorySlot, MemorySnapshot,
    MemoryTimings, Metric, MetricKind, NetworkAdapter, NetworkAdapterInfo, NetworkHistory,
    NetworkMetric, NetworkRates, NetworkShare, NetworkSnapshot, NetworkTotal, PcieLink, PcieLinks,
    Pressure, ProcessInfo, ProcessListSnapshot, ProcessState, Recordable, SOURCE_HISTORY_LEN,
    SensorHistory, SensorSamples, SourceHealth, SourceMetric, SourceReading, Ssd, SsdHealth,
    SsdInfo, SsdSnapshot, SsdWarning, SystemInfo, SystemSnapshot, Timestamp, TrafficChart,
    TrafficHistorySnapshot, TrafficKeeper, TrafficPeriod, VideoUsage, Volume, VolumeSpace,
    VramKind, is_status_metric,
};

impl Recordable for CpuSnapshot {
    const NAME: &'static str = "cpu";
    /// Version 1 had no sleep, and 0% for a core whose usage was not known yet.
    /// Version 3 added extended CPU hardware details, and version 4 the power.
    const VERSION: u16 = 4;
    const LOOKBACK: Duration = Duration::from_secs(CpuHistory::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let usage = self.usage.iter();
        let total = usage.clone().map(|usage| ("total".to_owned(), usage.total));
        let cores = usage.flat_map(|usage| &usage.cores);
        let cores = cores.filter_map(|core| Some((core_line(core.id), core.usage?)));
        let temperature = self.sensors.temperature_celsius;
        let temperature = temperature.map(|celsius| ("temperature".to_owned(), celsius));
        let power = self.sensors.power_watts;
        let power = power.map(|watts| ("power".to_owned(), watts));
        total.chain(cores).chain(temperature).chain(power).collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let cores = self.core_history.iter().map(|core| CoreHistory {
            id: core.id,
            samples: charts.means(&core_line(core.id)).unwrap_or_default(),
        });
        Some(Self {
            history: charts.means("total").unwrap_or_default(),
            core_history: cores.collect(),
            history_end: charts.end(),
            temperatures: long_samples(charts, "temperature"),
            power: long_samples(charts, "power"),
            ..self.clone()
        })
    }

    fn encode(&self, out: &mut Encoder) {
        out.option(self.info.model.as_deref(), Encoder::text);
        out.integer(self.info.cores.into());
        out.integer(self.info.threads.into());

        out.list(&self.sensors.clocks, |out, clock| {
            out.integer(clock.id.into());
            out.integer(clock.mhz.round() as u64);
        });
        out.option(self.sensors.limit_mhz, Encoder::hundredths);
        out.option(self.sensors.temperature_celsius, Encoder::celsius);

        out.option(self.usage.as_ref(), |out, usage| {
            out.hundredths(usage.total);
            out.list(&usage.cores, |out, core| {
                out.integer(core.id.into());
                out.option(core.usage, Encoder::hundredths);
                out.option(core.asleep, |out, asleep| out.integer(asleep.into()));
            });
        });

        // Version 3 extended CPU info.
        out.option(self.info.vendor.as_deref(), Encoder::text);
        out.option(self.info.vendor_id.as_deref(), Encoder::text);
        out.option(self.info.architecture.as_deref(), Encoder::text);
        out.option(self.info.packages, |out, v| out.integer(v.into()));
        out.option(self.info.family, |out, v| out.integer(v.into()));
        out.option(self.info.model_id, |out, v| out.integer(v.into()));
        out.option(self.info.stepping, |out, v| out.integer(v.into()));
        out.option(self.info.microcode.as_deref(), Encoder::text);
        out.option(self.info.min_mhz, |out, v| out.integer(v.into()));
        out.option(self.info.base_mhz, |out, v| out.integer(v.into()));
        out.option(self.info.max_mhz, |out, v| out.integer(v.into()));
        out.option(self.info.scaling_driver.as_deref(), Encoder::text);
        out.option(self.info.virtualization.as_deref(), Encoder::text);
        out.option(self.info.address_bits, |out, (phys, virt)| {
            out.integer(phys.into());
            out.integer(virt.into());
        });
        out.list(&self.info.caches, |out, cache| {
            out.integer(cache.level.into());
            out.text(&cache.kind);
            out.integer(cache.size);
            out.integer(cache.instances.into());
        });
        out.list(&self.info.extensions, |out, ext| out.text(ext));

        // Version 4.
        out.option(self.sensors.power_watts, Encoder::hundredths);
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=4).contains(&version) {
            return None;
        }
        let mut info = CpuInfo {
            model: input.option(|input| input.text().map(str::to_owned))?,
            cores: input.small_integer()?,
            threads: input.small_integer()?,
            ..Default::default()
        };
        let mut sensors = CpuSensors {
            clocks: input.list(|input| {
                Some(CoreClock {
                    id: input.small_integer()?,
                    mhz: input.integer()? as f32,
                })
            })?,
            limit_mhz: input.option(Decoder::hundredths)?,
            temperature_celsius: input.option(Decoder::celsius)?,
            power_watts: None,
        };
        let usage = input.option(|input| {
            Some(CpuUsage {
                total: input.hundredths()?,
                cores: input.list(|input| {
                    let id = input.small_integer()?;
                    Some(if version == 1 {
                        CoreUsage {
                            id,
                            usage: Some(input.hundredths()?),
                            asleep: None,
                        }
                    } else {
                        CoreUsage {
                            id,
                            usage: input.option(Decoder::hundredths)?,
                            asleep: input.option(|input| input.small_integer()?.try_into().ok())?,
                        }
                    })
                })?,
            })
        })?;
        if version >= 3 {
            let opt_text =
                |input: &mut Decoder| input.option(|input| input.text().map(str::to_owned));
            info.vendor = opt_text(input)?;
            info.vendor_id = opt_text(input)?;
            info.architecture = opt_text(input)?;
            info.packages = input.option(Decoder::small_integer)?;
            info.family = input.option(Decoder::small_integer)?;
            info.model_id = input.option(Decoder::small_integer)?;
            info.stepping = input.option(Decoder::small_integer)?;
            info.microcode = opt_text(input)?;
            info.min_mhz = input.option(Decoder::small_integer)?;
            info.base_mhz = input.option(Decoder::small_integer)?;
            info.max_mhz = input.option(Decoder::small_integer)?;
            info.scaling_driver = opt_text(input)?;
            info.virtualization = opt_text(input)?;
            info.address_bits =
                input.option(|input| Some((input.small_integer()?, input.small_integer()?)))?;
            info.caches = input.list(|input| {
                Some(CpuCache {
                    level: input.small_integer()?,
                    kind: input.text()?.to_owned(),
                    size: input.integer()?,
                    instances: input.small_integer()?,
                })
            })?;
            info.extensions = input.list(|input| input.text().map(str::to_owned))?;
        }
        if version >= 4 {
            sensors.power_watts = input.option(Decoder::hundredths)?;
        }
        Some(Self {
            info: info.into(),
            sensors,
            usage,
            history: [].into(),
            core_history: Vec::new(),
            history_end: 0,
            temperatures: SensorSamples::default(),
            power: SensorSamples::default(),
        })
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let history: CpuHistory = rebuild_history(&records, |record| record.usage.clone());
        let temperatures: SensorHistory<_> =
            // Only where there is usage, so that their charts line up.
            rebuild_history(&records, |record| {
                record.usage.as_ref().map(|_| record.measured_temperatures())
            });
        let power: SensorHistory<_> = rebuild_history(&records, |record| {
            record.usage.as_ref().map(|_| record.measured_power())
        });
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.history = history.total();
        snapshot.core_history = history.cores();
        snapshot.history_end = history.end();
        snapshot.set_temperatures(&temperatures);
        snapshot.set_power(&power);
        Some(snapshot)
    }

    fn chart_slots(records: &[(Timestamp, Self)]) -> u64 {
        rebuild_history(records, |record| record.usage.as_ref().map(|_| ())).end()
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        self.history_end += dropped;
        self.temperatures.end += dropped;
        self.power.end += dropped;
    }
}

impl Recordable for MemorySnapshot {
    const NAME: &'static str = "memory";
    /// Version 1 had only the sizes, version 2 added the details, version 3 added module info,
    /// pressure, compression, and rates, version 4 added full per-slot details, and version 5 the
    /// power.
    const VERSION: u16 = 5;
    const LOOKBACK: Duration = Duration::from_secs(MemoryHistory::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let measured = self.measured().unwrap_or_default();
        let power = self.power_watts.map(|watts| ("power".to_owned(), watts));
        metric_values("memory", measured).chain(power).collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        Some(Self {
            history: long_lines(charts, "memory"),
            history_end: charts.end(),
            power: long_samples(charts, "power"),
            ..self.clone()
        })
    }

    fn encode(&self, out: &mut Encoder) {
        out.integer(self.total);
        out.integer(self.available);
        out.integer(self.cached);
        out.integer(self.swap_total);
        out.integer(self.swap_free);
        out.option(self.details, |out, details| {
            // Without `..`, so that a new field cannot be forgotten here.
            let MemoryDetails {
                free,
                committed,
                commit_limit,
                active,
                inactive,
                anonymous,
                mapped,
                shared,
                buffers,
                slab_reclaimable,
                slab_unreclaimable,
                page_tables,
                kernel_stacks,
                dirty,
            } = details;
            for bytes in [
                free,
                committed,
                commit_limit,
                active,
                inactive,
                anonymous,
                mapped,
                shared,
                buffers,
                slab_reclaimable,
                slab_unreclaimable,
                page_tables,
                kernel_stacks,
                dirty,
            ] {
                out.integer(bytes);
            }
        });

        out.option(self.info.slots, |out, slots| out.integer(slots.into()));
        out.list(&self.info.modules, encode_memory_module_v3);
        out.option(self.pressure, encode_pressure);
        out.option(self.compressed, |out, compressed| {
            out.integer(compressed.original);
            out.integer(compressed.stored);
        });
        out.option(self.rates, |out, rates| {
            out.integer(rates.hard_faults);
            out.integer(rates.swapped_in);
            out.integer(rates.swapped_out);
        });

        // Version 4 extended memory info and per-slot details.
        out.option(self.info.max_capacity, Encoder::integer);
        out.list(&self.info.modules, encode_memory_module_extra);
        out.list(&self.info.slot_details, |out, slot| {
            out.integer(slot.index.into());
            out.option(slot.locator.as_deref(), Encoder::text);
            out.option(slot.bank_locator.as_deref(), Encoder::text);
            out.option(slot.form_factor.as_deref(), Encoder::text);
            out.option(slot.module.as_ref(), |out, module| {
                encode_memory_module_v3(out, module);
                encode_memory_module_extra(out, module);
            });
        });

        // Version 5.
        out.option(self.power_watts, Encoder::hundredths);
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=5).contains(&version) {
            return None;
        }
        let mut snapshot = Self {
            total: input.integer()?,
            available: input.integer()?,
            cached: input.integer()?,
            swap_total: input.integer()?,
            swap_free: input.integer()?,
            details: if version == 1 {
                None
            } else {
                input.option(|input| {
                    Some(MemoryDetails {
                        free: input.integer()?,
                        committed: input.integer()?,
                        commit_limit: input.integer()?,
                        active: input.integer()?,
                        inactive: input.integer()?,
                        anonymous: input.integer()?,
                        mapped: input.integer()?,
                        shared: input.integer()?,
                        buffers: input.integer()?,
                        slab_reclaimable: input.integer()?,
                        slab_unreclaimable: input.integer()?,
                        page_tables: input.integer()?,
                        kernel_stacks: input.integer()?,
                        dirty: input.integer()?,
                    })
                })?
            },
            ..Default::default()
        };
        if version < 3 {
            return Some(snapshot);
        }
        let mut info = MemoryInfo {
            slots: input.option(Decoder::small_integer)?,
            modules: input.list(decode_memory_module_v3)?,
            ..Default::default()
        };
        snapshot.pressure = input.option(decode_pressure)?;
        snapshot.compressed = input.option(|input| {
            Some(CompressedMemory {
                original: input.integer()?,
                stored: input.integer()?,
            })
        })?;
        snapshot.rates = input.option(|input| {
            Some(MemoryRates {
                hard_faults: input.integer()?,
                swapped_in: input.integer()?,
                swapped_out: input.integer()?,
            })
        })?;
        if version >= 4 {
            info.max_capacity = input.option(Decoder::integer)?;
            let extras = input.list(decode_memory_module_extra)?;
            for (module, extra) in info.modules.iter_mut().zip(extras) {
                apply_memory_module_extra(module, extra);
            }
            info.slot_details = input.list(|input| {
                let index = input.small_integer()?;
                let locator = input.option(|input| input.text().map(str::to_owned))?;
                let bank_locator = input.option(|input| input.text().map(str::to_owned))?;
                let form_factor = input.option(|input| input.text().map(str::to_owned))?;
                let module = input.option(|input| {
                    let mut module = decode_memory_module_v3(input)?;
                    let extra = decode_memory_module_extra(input)?;
                    apply_memory_module_extra(&mut module, extra);
                    Some(module)
                })?;
                Some(MemorySlot {
                    index,
                    locator,
                    bank_locator,
                    form_factor,
                    module,
                })
            })?;
        }
        if version >= 5 {
            snapshot.power_watts = input.option(Decoder::hundredths)?;
        }
        snapshot.info = info.into();
        Some(snapshot)
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let history: MemoryHistory = rebuild_history(&records, Self::measured);
        let power: SensorHistory<_> = rebuild_history(&records, |record| {
            record.measured().map(|_| record.measured_power())
        });
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.history = history.metrics();
        snapshot.history_end = history.end();
        snapshot.set_power(&power);
        Some(snapshot)
    }

    fn chart_slots(records: &[(Timestamp, Self)]) -> u64 {
        rebuild_history(records, Self::measured).end()
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        self.history_end += dropped;
        self.power.end += dropped;
    }
}

fn encode_memory_module_v3(out: &mut Encoder, module: &MemoryModule) {
    out.integer(module.size);
    out.option(module.kind.as_deref(), Encoder::text);
    out.option(module.speed, |out, speed| out.integer(speed.into()));
    out.option(module.brand.as_deref(), Encoder::text);
    out.option(module.part.as_deref(), Encoder::text);
    out.option(module.timings, |out, timings| {
        out.integer(timings.cas.into());
        out.integer(timings.row_to_column.into());
        out.integer(timings.precharge.into());
        out.integer(timings.active.into());
    });
}

fn decode_memory_module_v3(input: &mut Decoder) -> Option<MemoryModule> {
    Some(MemoryModule {
        size: input.integer()?,
        kind: input.option(|input| input.text().map(str::to_owned))?,
        speed: input.option(Decoder::small_integer)?,
        brand: input.option(|input| input.text().map(str::to_owned))?,
        part: input.option(|input| input.text().map(str::to_owned))?,
        timings: input.option(|input| {
            Some(MemoryTimings {
                cas: input.small_integer()?,
                row_to_column: input.small_integer()?,
                precharge: input.small_integer()?,
                active: input.small_integer()?,
            })
        })?,
        ..Default::default()
    })
}

struct MemoryModuleExtra {
    max_speed: Option<u32>,
    serial: Option<String>,
    form_factor: Option<String>,
    type_detail: Option<String>,
    rank: Option<u32>,
    data_width: Option<u32>,
    total_width: Option<u32>,
    voltage_mv: Option<u32>,
}

fn encode_memory_module_extra(out: &mut Encoder, module: &MemoryModule) {
    out.option(module.max_speed, |out, v| out.integer(v.into()));
    out.option(module.serial.as_deref(), Encoder::text);
    out.option(module.form_factor.as_deref(), Encoder::text);
    out.option(module.type_detail.as_deref(), Encoder::text);
    out.option(module.rank, |out, v| out.integer(v.into()));
    out.option(module.data_width, |out, v| out.integer(v.into()));
    out.option(module.total_width, |out, v| out.integer(v.into()));
    out.option(module.voltage_mv, |out, v| out.integer(v.into()));
}

fn decode_memory_module_extra(input: &mut Decoder) -> Option<MemoryModuleExtra> {
    let opt_text = |input: &mut Decoder| input.option(|input| input.text().map(str::to_owned));
    Some(MemoryModuleExtra {
        max_speed: input.option(Decoder::small_integer)?,
        serial: opt_text(input)?,
        form_factor: opt_text(input)?,
        type_detail: opt_text(input)?,
        rank: input.option(Decoder::small_integer)?,
        data_width: input.option(Decoder::small_integer)?,
        total_width: input.option(Decoder::small_integer)?,
        voltage_mv: input.option(Decoder::small_integer)?,
    })
}

fn apply_memory_module_extra(module: &mut MemoryModule, extra: MemoryModuleExtra) {
    module.max_speed = extra.max_speed;
    module.serial = extra.serial;
    module.form_factor = extra.form_factor;
    module.type_detail = extra.type_detail;
    module.rank = extra.rank;
    module.data_width = extra.data_width;
    module.total_width = extra.total_width;
    module.voltage_mv = extra.voltage_mv;
}

impl Recordable for GpuSnapshot {
    const NAME: &'static str = "gpu";
    /// Version 2 added the kind of memory, version 3 added extended GPU details and power draw.
    const VERSION: u16 = 3;
    const LOOKBACK: Duration = Duration::from_secs(GpuHistory::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let metrics = self.measured().into_iter();
        let metrics = metrics.flat_map(|(gpu, measured)| metric_values(&gpu.address, measured));
        let temperatures = self.measured_temperatures().into_iter();
        let temperatures = temperatures.map(|(gpu, celsius)| (gpu_heat(&gpu), celsius));
        let power = self.measured_power().into_iter();
        let power = power.map(|(gpu, watts)| (gpu_power(&gpu), watts));
        metrics.chain(temperatures).chain(power).collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let mut snapshot = self.clone();
        for gpu in &mut snapshot.gpus {
            gpu.history = long_lines(charts, &gpu.info.address);
            gpu.temperatures = long_samples(charts, &gpu_heat(&gpu.info));
            gpu.power = long_samples(charts, &gpu_power(&gpu.info));
        }
        snapshot.history_end = charts.end();
        Some(snapshot)
    }

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.gpus, |out, gpu| {
            out.text(&gpu.info.name);
            out.text(&gpu.info.address);
            out.option(gpu.info.integrated, Encoder::flag);
            out.flag(gpu.asleep);
            out.option(gpu.pcie, encode_links);

            // Without `..`, so that a new field cannot be forgotten here.
            let GpuReadings {
                usage,
                engines,
                vram,
                vram_kind,
                shared,
                clocks,
                temperature_celsius,
                power_watts,
            } = gpu.readings;
            out.option(usage, Encoder::hundredths);
            out.option(engines, |out, engines| {
                out.hundredths(engines.render);
                out.hundredths(engines.compute);
                out.hundredths(engines.copy);
                match engines.video {
                    VideoUsage::Separate { decode, encode } => {
                        out.integer(0);
                        out.hundredths(decode);
                        out.hundredths(encode);
                    }
                    VideoUsage::Combined(usage) => {
                        out.integer(1);
                        out.hundredths(usage);
                    }
                }
            });
            for memory in [vram, shared] {
                out.option(memory, |out, memory| {
                    out.integer(memory.used);
                    out.integer(memory.total);
                });
            }
            out.option(clocks.core_mhz, Encoder::hundredths);
            out.option(clocks.core_limit_mhz, Encoder::hundredths);
            out.option(clocks.memory_mhz, Encoder::hundredths);
            out.option(temperature_celsius, Encoder::celsius);
            out.option(vram_kind.map(VramKind::label), Encoder::text);

            // Version 3 extended GPU info and power draw.
            out.option(gpu.info.brand.as_deref(), Encoder::text);
            out.option(gpu.info.driver.as_deref(), Encoder::text);
            out.option(gpu.info.vendor_id, |out, v| out.integer(v.into()));
            out.option(gpu.info.device_id, |out, v| out.integer(v.into()));
            out.option(gpu.info.subsystem_vendor_id, |out, v| out.integer(v.into()));
            out.option(gpu.info.subsystem_device_id, |out, v| out.integer(v.into()));
            out.option(gpu.info.subsystem_vendor.as_deref(), Encoder::text);
            out.option(gpu.info.revision, |out, v| out.integer(v.into()));
            out.option(gpu.info.vbios.as_deref(), Encoder::text);
            out.option(gpu.info.boot_vga, Encoder::flag);
            out.option(power_watts, Encoder::hundredths);
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=3).contains(&version) {
            return None;
        }
        let memory = |input: &mut Decoder| {
            Some(GpuMemory {
                used: input.integer()?,
                total: input.integer()?,
            })
        };
        let gpus = input.list(|input| {
            let mut info = GpuInfo {
                name: input.text()?.to_owned(),
                address: input.text()?.to_owned(),
                integrated: input.option(Decoder::flag)?,
                ..Default::default()
            };
            let asleep = input.flag()?;
            let pcie = input.option(decode_links)?;
            let mut readings = GpuReadings {
                usage: input.option(Decoder::hundredths)?,
                engines: input.option(|input| {
                    Some(GpuEngines {
                        render: input.hundredths()?,
                        compute: input.hundredths()?,
                        copy: input.hundredths()?,
                        video: match input.integer()? {
                            0 => VideoUsage::Separate {
                                decode: input.hundredths()?,
                                encode: input.hundredths()?,
                            },
                            1 => VideoUsage::Combined(input.hundredths()?),
                            _ => return None,
                        },
                    })
                })?,
                vram: input.option(memory)?,
                shared: input.option(memory)?,
                clocks: GpuClocks {
                    core_mhz: input.option(Decoder::hundredths)?,
                    core_limit_mhz: input.option(Decoder::hundredths)?,
                    memory_mhz: input.option(Decoder::hundredths)?,
                },
                temperature_celsius: input.option(Decoder::celsius)?,
                vram_kind: if version == 1 {
                    None
                } else {
                    input.option(|input| VramKind::from_label(input.text()?))?
                },
                power_watts: None,
            };
            if version >= 3 {
                let opt_text =
                    |input: &mut Decoder| input.option(|input| input.text().map(str::to_owned));
                info.brand = opt_text(input)?;
                info.driver = opt_text(input)?;
                info.vendor_id = input.option(Decoder::small_integer)?;
                info.device_id = input.option(Decoder::small_integer)?;
                info.subsystem_vendor_id = input.option(Decoder::small_integer)?;
                info.subsystem_device_id = input.option(Decoder::small_integer)?;
                info.subsystem_vendor = opt_text(input)?;
                info.revision = input.option(Decoder::small_integer)?;
                info.vbios = opt_text(input)?;
                info.boot_vga = input.option(Decoder::flag)?;
                readings.power_watts = input.option(Decoder::hundredths)?;
            }
            Some(Gpu {
                info: info.into(),
                asleep,
                pcie,
                readings,
                history: Lines::default(),
                temperatures: SensorSamples::default(),
                power: SensorSamples::default(),
            })
        })?;
        Some(Self {
            gpus,
            history_end: 0,
        })
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let history: GpuHistory = rebuild_history(&records, |record| Some(record.measured()));
        let temperatures: SensorHistory<_> =
            rebuild_history(&records, |record| Some(record.measured_temperatures()));
        let power: SensorHistory<_> =
            rebuild_history(&records, |record| Some(record.measured_power()));
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.set_history(&history);
        snapshot.set_temperatures(&temperatures);
        snapshot.set_power(&power);
        Some(snapshot)
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        self.history_end += dropped;
        for gpu in &mut self.gpus {
            gpu.temperatures.end += dropped;
            gpu.power.end += dropped;
        }
    }
}

impl Recordable for DiskSnapshot {
    const NAME: &'static str = "disk";
    const VERSION: u16 = 1;
    const LOOKBACK: Duration = Duration::from_secs(DiskHistory::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let metrics = self.measured().into_iter();
        metrics
            .flat_map(|(disk, measured)| metric_values(&disk_line(&disk), measured))
            .collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let mut snapshot = self.clone();
        for disk in &mut snapshot.disks {
            disk.history = long_lines(charts, &disk_line(&disk.info));
        }
        snapshot.history_end = charts.end();
        Some(snapshot)
    }

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.disks, |out, disk| {
            // Without `..`, so that a new field cannot be forgotten here.
            let DiskInfo {
                name,
                model,
                size,
                kind,
                connection,
                removable,
            } = &*disk.info;
            out.text(name);
            out.option(model.as_deref(), Encoder::text);
            out.integer(*size);
            out.option(kind.map(DiskKind::label), Encoder::text);
            out.option(connection.map(DiskConnection::label), Encoder::text);
            out.flag(*removable);

            out.option(disk.activity, |out, activity| {
                out.hundredths(activity.busy);
                for traffic in [activity.reads, activity.writes] {
                    out.integer(traffic.bytes);
                    out.hundredths(traffic.requests);
                    out.option(traffic.latency, Encoder::hundredths);
                }
                out.hundredths(activity.queue);
            });
            out.list(&disk.volumes, encode_volume);
        });
        out.option(self.pressure, encode_pressure);
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let traffic = |input: &mut Decoder| {
            Some(DiskTraffic {
                bytes: input.integer()?,
                requests: input.hundredths()?,
                latency: input.option(Decoder::hundredths)?,
            })
        };
        let disks = input.list(|input| {
            let info = DiskInfo {
                name: input.text()?.to_owned(),
                model: input.option(|input| input.text().map(str::to_owned))?,
                size: input.integer()?,
                kind: input.option(|input| DiskKind::from_label(input.text()?))?,
                connection: input.option(|input| DiskConnection::from_label(input.text()?))?,
                removable: input.flag()?,
            };
            Some(Disk {
                info: info.into(),
                activity: input.option(|input| {
                    Some(DiskActivity {
                        busy: input.hundredths()?,
                        reads: traffic(input)?,
                        writes: traffic(input)?,
                        queue: input.hundredths()?,
                    })
                })?,
                volumes: input.list(decode_volume)?,
                history: Lines::default(),
            })
        })?;
        Some(Self {
            disks,
            pressure: input.option(decode_pressure)?,
            history_end: 0,
        })
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let history: DiskHistory = rebuild_history(&records, |record| Some(record.measured()));
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.set_history(&history);
        Some(snapshot)
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        self.history_end += dropped;
    }
}

impl Recordable for SsdSnapshot {
    const NAME: &'static str = "ssd";
    const VERSION: u16 = 1;
    /// All of them, so that the chart of the temperature is the same in the past.
    const RECORD_EVERY: Duration = Self::EVERY;
    const LOOKBACK: Duration =
        Duration::from_secs(Self::EVERY.as_secs() * SensorHistory::<SsdInfo>::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let temperatures = self.measured_temperatures().into_iter();
        temperatures
            .map(|(ssd, celsius)| (ssd_line(&ssd), celsius))
            .collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let mut snapshot = self.clone();
        for ssd in &mut snapshot.ssds {
            ssd.temperatures = long_samples(charts, &ssd_line(&ssd.info));
        }
        Some(snapshot)
    }

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.ssds, |out, ssd| {
            out.text(&ssd.info.name);
            out.option(ssd.info.firmware.as_deref(), Encoder::text);
            out.option(ssd.info.temperature_limit_celsius, Encoder::celsius);
            out.option(ssd.temperature_celsius, Encoder::celsius);
            out.option(ssd.pcie, encode_links);
            out.option(ssd.health.as_ref(), |out, health| {
                // Without `..`, so that a new field cannot be forgotten here.
                let SsdHealth {
                    updated,
                    warnings,
                    wear,
                    spare,
                    read,
                    written,
                    hours_on,
                    power_cycles,
                    unsafe_shutdowns,
                    media_errors,
                } = health;
                out.option(updated.map(|time| time.0), Encoder::integer);
                out.list(warnings, |out, warning| out.text(warning.code()));
                out.option(*wear, Encoder::hundredths);
                out.option(*spare, Encoder::hundredths);
                for count in [
                    read,
                    written,
                    hours_on,
                    power_cycles,
                    unsafe_shutdowns,
                    media_errors,
                ] {
                    out.option(*count, Encoder::integer);
                }
            });
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let ssds = input.list(|input| {
            let info = SsdInfo {
                name: input.text()?.to_owned(),
                firmware: input.option(|input| input.text().map(str::to_owned))?,
                temperature_limit_celsius: input.option(Decoder::celsius)?,
            };
            Some(Ssd {
                info: info.into(),
                temperature_celsius: input.option(Decoder::celsius)?,
                temperatures: SensorSamples::default(),
                pcie: input.option(decode_links)?,
                health: input.option(|input| {
                    Some(SsdHealth {
                        updated: input.option(Decoder::integer)?.map(Timestamp),
                        warnings: input.list(|input| SsdWarning::from_code(input.text()?))?,
                        wear: input.option(Decoder::hundredths)?,
                        spare: input.option(Decoder::hundredths)?,
                        read: input.option(Decoder::integer)?,
                        written: input.option(Decoder::integer)?,
                        hours_on: input.option(Decoder::integer)?,
                        power_cycles: input.option(Decoder::integer)?,
                        unsafe_shutdowns: input.option(Decoder::integer)?,
                        media_errors: input.option(Decoder::integer)?,
                    })
                })?,
            })
        })?;
        Some(Self { ssds })
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let temperatures: SensorHistory<_> =
            rebuild_history(&records, |record| Some(record.measured_temperatures()));
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.set_temperatures(&temperatures);
        Some(snapshot)
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        for ssd in &mut self.ssds {
            ssd.temperatures.end += dropped;
        }
    }
}

fn encode_pressure(out: &mut Encoder, pressure: Pressure) {
    out.hundredths(pressure.some);
    out.hundredths(pressure.full);
}

fn decode_pressure(input: &mut Decoder) -> Option<Pressure> {
    Some(Pressure {
        some: input.hundredths()?,
        full: input.hundredths()?,
    })
}

fn encode_links(out: &mut Encoder, links: PcieLinks) {
    for link in [links.current, links.max] {
        out.hundredths(link.speed);
        out.integer(link.lanes.into());
    }
}

fn decode_links(input: &mut Decoder) -> Option<PcieLinks> {
    let mut link = || {
        Some(PcieLink {
            speed: input.hundredths()?,
            lanes: input.small_integer()?,
        })
    };
    Some(PcieLinks {
        current: link()?,
        max: link()?,
    })
}

fn core_line(id: u32) -> String {
    format!("core {id}")
}

fn gpu_heat(gpu: &GpuInfo) -> String {
    format!("{} temperature", gpu.address)
}

fn gpu_power(gpu: &GpuInfo) -> String {
    format!("{} power", gpu.address)
}

fn disk_line(disk: &DiskInfo) -> String {
    let model = disk.model.as_deref().unwrap_or_default();
    format!("{} {model} {}", disk.name, disk.size)
}

fn ssd_line(ssd: &SsdInfo) -> String {
    let firmware = ssd.firmware.as_deref().unwrap_or_default();
    format!("{} {firmware}", ssd.name)
}

fn adapter_line(adapter: &NetworkAdapterInfo, metric: NetworkMetric) -> String {
    let model = adapter.model.as_deref().unwrap_or_default();
    format!("{} {model} {metric:?}", adapter.name)
}

fn source_line(source: &str, metric: &SourceMetric) -> String {
    format!("{source} {}", metric.series_key())
}

/// The long chart values of the metrics of `device`.
fn metric_values<M: Metric>(
    device: &str,
    measured: Measured<M>,
) -> impl Iterator<Item = (String, f32)> + use<M> {
    let device = device.to_owned();
    let measured = measured.into_iter();
    measured.map(move |(metric, value)| (format!("{device} {metric:?}"), value))
}

/// What [`metric_values`] became.
fn long_lines<M: Metric>(charts: &LongCharts, device: &str) -> Lines<M> {
    let line = |metric: &M| Some((*metric, charts.means(&format!("{device} {metric:?}"))?));
    M::ALL.iter().filter_map(line).collect()
}

fn long_samples(charts: &LongCharts, line: &str) -> SensorSamples {
    SensorSamples {
        samples: charts.means(line).unwrap_or_default(),
        end: charts.end(),
    }
}

/// The chart as it was at the last record, with a gap wherever nothing was recorded for a while.
pub(crate) fn rebuild_history<R: Recordable, T>(
    records: &[(Timestamp, R)],
    sample: impl Fn(&R) -> Option<T>,
) -> History<T> {
    let mut history = History::default();
    let mut previous: Option<Timestamp> = None;
    for (time, record) in records {
        if previous.is_some_and(|previous| time.since(previous) > R::RECORD_EVERY * 3) {
            history.mark_gap();
        }
        match sample(record) {
            Some(sample) => history.push(sample),
            None => history.mark_gap(),
        }
        previous = Some(*time);
    }
    history
}

impl Recordable for AppListSnapshot {
    const NAME: &'static str = "apps";
    /// Version 1 had no PIDs.
    const VERSION: u16 = 2;
    /// They take about 1 KB per record.
    const RECORD_EVERY: Duration = Duration::from_secs(5);

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.apps, |out, app| {
            out.text(&app.id);
            out.text(&app.name);
            out.integer(app.processes.into());
            out.option(app.pids.as_ref(), |out, pids| {
                out.list(pids, |out, pid| out.integer((*pid).into()));
            });
            out.option(app.cpu, Encoder::hundredths);
            out.option(app.memory, Encoder::integer);
            out.option(app.gpu, Encoder::hundredths);
            out.option(app.network, |out, network| {
                out.integer(network.received);
                out.integer(network.sent);
            });
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=2).contains(&version) {
            return None;
        }
        let apps = input.list(|input| {
            Some(AppInfo {
                id: input.text()?.into(),
                name: input.text()?.into(),
                processes: input.small_integer()?,
                pids: if version == 1 {
                    None
                } else {
                    input.option(|input| input.list(Decoder::small_integer))?
                },
                cpu: input.option(Decoder::hundredths)?,
                memory: input.option(Decoder::integer)?,
                gpu: input.option(Decoder::hundredths)?,
                network: input.option(|input| {
                    Some(NetworkRates {
                        received: input.integer()?,
                        sent: input.integer()?,
                    })
                })?,
                live: None,
            })
        })?;
        Some(Self { apps })
    }

    fn encode_live(&self, out: &mut Encoder) {
        for app in &self.apps {
            out.option(app.live.as_ref(), |out, live| {
                out.list(&live.processes, |out, (pid, start_time)| {
                    out.integer((*pid).into());
                    out.integer(*start_time);
                });
                out.flag(live.paused);
            });
        }
    }

    fn decode_live(&mut self, input: &mut Decoder) -> Option<()> {
        for app in &mut self.apps {
            app.live = input.option(|input| {
                Some(LiveApp {
                    processes: input
                        .list(|input| Some((input.small_integer()?, input.integer()?)))?,
                    paused: input.flag()?,
                })
            })?;
        }
        Some(())
    }
}

impl Recordable for ProcessListSnapshot {
    const NAME: &'static str = "processes";
    /// Version 1 had no parents, and version 2 did not tell what is a process's own memory.
    const VERSION: u16 = 3;
    /// Hundreds of processes take over 10 KB per record.
    const RECORD_EVERY: Duration = Duration::from_secs(10);

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.processes, |out, process| {
            out.integer(process.pid.into());
            out.text(&process.name);
            out.option(process.cpu, Encoder::hundredths);
            out.integer(process.rss_bytes);
            out.integer(state_letter(process.state).into());
            out.option(process.parent.map(u64::from), Encoder::integer);
            out.option(process.own_bytes, Encoder::integer);
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=3).contains(&version) {
            return None;
        }
        let processes = input.list(|input| {
            Some(ProcessInfo {
                pid: input.small_integer()?,
                name: input.text()?.into(),
                cpu: input.option(Decoder::hundredths)?,
                rss_bytes: input.integer()?,
                state: ProcessState::from_letter(char::from_u32(input.small_integer()?)?),
                parent: if version == 1 {
                    None
                } else {
                    input.option(Decoder::small_integer)?
                },
                own_bytes: if version < 3 {
                    None
                } else {
                    input.option(Decoder::integer)?
                },
                live: None,
            })
        })?;
        Some(Self { processes })
    }

    fn encode_live(&self, out: &mut Encoder) {
        for process in &self.processes {
            out.option(process.live, |out, live| out.integer(live.start_time));
        }
    }

    fn decode_live(&mut self, input: &mut Decoder) -> Option<()> {
        for process in &mut self.processes {
            process.live = input.option(|input| {
                Some(LiveProcess {
                    start_time: input.integer()?,
                })
            })?;
        }
        Some(())
    }
}

impl Recordable for SystemSnapshot {
    const NAME: &'static str = "system";
    /// Version 2 added extended motherboard, system, chassis, and firmware release details, and
    /// version 3 the power of the batteries.
    const VERSION: u16 = 3;
    /// It changes slowly.
    const RECORD_EVERY: Duration = Duration::from_secs(10);

    fn encode(&self, out: &mut Encoder) {
        // Without `..`, so that a new field cannot be forgotten here.
        let SystemInfo {
            host_name,
            os,
            kernel,
            architecture,
            desktop,
            session,
            chassis,
            model,
            board,
            board_vendor,
            board_model,
            board_version,
            sys_vendor,
            product_name,
            product_version,
            product_family,
            chassis_vendor,
            chassis_version,
            chipset,
            pci_devices_count,
            firmware,
        } = &*self.info;
        let FirmwareInfo {
            vendor,
            version,
            release,
            date,
            uefi,
            secure_boot,
        } = firmware;
        for text in [
            host_name,
            os,
            kernel,
            architecture,
            desktop,
            session,
            model,
            board,
            vendor,
            version,
            date,
        ] {
            out.option(text.as_deref(), Encoder::text);
        }
        out.option(chassis.map(Chassis::label), Encoder::text);
        out.flag(*uefi);
        out.option(*secure_boot, Encoder::flag);

        out.option(self.uptime, Encoder::integer);
        out.option(self.load, |out, load| {
            out.hundredths(load.one);
            out.hundredths(load.five);
            out.hundredths(load.fifteen);
        });
        out.list(&self.displays, |out, display| {
            out.text(&display.connector);
            out.option(display.name.as_deref(), Encoder::text);
            out.option(display.resolution, |out, (width, height)| {
                out.integer(width.into());
                out.integer(height.into());
            });
            out.option(display.diagonal_inches, Encoder::hundredths);
        });
        out.list(&self.batteries, |out, battery| {
            out.text(&battery.name);
            out.option(battery.charge, Encoder::hundredths);
            out.option(battery.state.map(BatteryState::label), Encoder::text);
            out.option(battery.health, Encoder::hundredths);
            out.option(battery.cycles, |out, cycles| out.integer(cycles.into()));
        });

        // Version 2 extended motherboard & system details.
        for text in [
            board_vendor,
            board_model,
            board_version,
            sys_vendor,
            product_name,
            product_version,
            product_family,
            chassis_vendor,
            chassis_version,
            chipset,
            release,
        ] {
            out.option(text.as_deref(), Encoder::text);
        }
        out.option(*pci_devices_count, |out, count| out.integer(count.into()));

        // Version 3, in the order of the batteries.
        for battery in &self.batteries {
            out.option(battery.power_watts, Encoder::hundredths);
        }
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if !(1..=3).contains(&version) {
            return None;
        }
        let opt_text = |input: &mut Decoder| input.option(|input| input.text().map(str::to_owned));
        // In the same order as they were written.
        let mut info = SystemInfo {
            host_name: opt_text(input)?,
            os: opt_text(input)?,
            kernel: opt_text(input)?,
            architecture: opt_text(input)?,
            desktop: opt_text(input)?,
            session: opt_text(input)?,
            model: opt_text(input)?,
            board: opt_text(input)?,
            chassis: None,
            firmware: FirmwareInfo {
                vendor: opt_text(input)?,
                version: opt_text(input)?,
                date: opt_text(input)?,
                uefi: false,
                secure_boot: None,
                ..Default::default()
            },
            ..Default::default()
        };
        info.chassis = input.option(|input| Chassis::from_label(input.text()?))?;
        info.firmware.uefi = input.flag()?;
        info.firmware.secure_boot = input.option(Decoder::flag)?;
        let uptime = input.option(Decoder::integer)?;
        let load = input.option(|input| {
            Some(LoadAverage {
                one: input.hundredths()?,
                five: input.hundredths()?,
                fifteen: input.hundredths()?,
            })
        })?;
        let displays = input.list(|input| {
            Some(Display {
                connector: input.text()?.to_owned(),
                name: input.option(|input| input.text().map(str::to_owned))?,
                resolution: input
                    .option(|input| Some((input.small_integer()?, input.small_integer()?)))?,
                diagonal_inches: input.option(Decoder::hundredths)?,
            })
        })?;
        let mut batteries = input.list(|input| {
            Some(Battery {
                name: input.text()?.to_owned(),
                charge: input.option(Decoder::hundredths)?,
                state: input.option(|input| BatteryState::from_label(input.text()?))?,
                health: input.option(Decoder::hundredths)?,
                cycles: input.option(Decoder::small_integer)?,
                power_watts: None,
            })
        })?;
        if version >= 2 {
            info.board_vendor = opt_text(input)?;
            info.board_model = opt_text(input)?;
            info.board_version = opt_text(input)?;
            info.sys_vendor = opt_text(input)?;
            info.product_name = opt_text(input)?;
            info.product_version = opt_text(input)?;
            info.product_family = opt_text(input)?;
            info.chassis_vendor = opt_text(input)?;
            info.chassis_version = opt_text(input)?;
            info.chipset = opt_text(input)?;
            info.firmware.release = opt_text(input)?;
            info.pci_devices_count = input.option(Decoder::small_integer)?;
        }
        if version >= 3 {
            for battery in &mut batteries {
                battery.power_watts = input.option(Decoder::hundredths)?;
            }
        }
        Some(Self {
            info: info.into(),
            uptime,
            load,
            displays,
            batteries,
        })
    }
}

impl Recordable for NetworkSnapshot {
    const NAME: &'static str = "network";
    const VERSION: u16 = 1;
    /// All of them, so that the chart is the same in the past. An adapter takes about 50 bytes.
    const RECORD_EVERY: Duration = Duration::from_secs(1);
    const LOOKBACK: Duration = Duration::from_secs(NetworkHistory::LEN as u64);

    const HAS_CHARTS: bool = true;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let adapters = self.measured().into_iter();
        adapters
            .flat_map(|(adapter, rates)| {
                let rate = |metric: &NetworkMetric| {
                    (adapter_line(&adapter, *metric), metric.of(rates) as f32)
                };
                NetworkMetric::ALL.iter().map(rate).collect::<Vec<_>>()
            })
            .collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let mut snapshot = self.clone();
        for adapter in &mut snapshot.adapters {
            let rates = NetworkMetric::ALL.iter().filter_map(|metric| {
                let rates = charts.means(&adapter_line(&adapter.info, *metric))?;
                Some((*metric, rates))
            });
            adapter.chart = TrafficChart::of_rates(rates.collect());
        }
        snapshot.history_end = charts.end();
        Some(snapshot)
    }

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.adapters, |out, adapter| {
            // Without `..`, so that a new field cannot be forgotten here.
            let NetworkAdapter {
                info,
                connected,
                link_mbps,
                addresses,
                rates,
                total,
                chart: _,
            } = adapter;
            out.text(&info.name);
            out.option(info.model.as_deref(), Encoder::text);
            out.text(info.kind.label());
            out.flag(*connected);
            out.option(*link_mbps, |out, speed| out.integer(speed.into()));
            out.list(addresses, |out, address| out.text(&address.to_string()));
            out.option(*rates, |out, rates| {
                out.integer(rates.received);
                out.integer(rates.sent);
            });
            out.option(*total, |out, total| {
                out.integer(total.received);
                out.integer(total.sent);
            });
        });
        out.list(&self.shares, |out, share| {
            out.text(&share.source);
            encode_volume(out, &share.volume);
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        Some(Self {
            adapters: input.list(|input| {
                let info = NetworkAdapterInfo {
                    name: input.text()?.to_owned(),
                    model: input.option(|input| input.text().map(str::to_owned))?,
                    kind: AdapterKind::from_label(input.text()?)?,
                };
                Some(NetworkAdapter {
                    info: info.into(),
                    connected: input.flag()?,
                    link_mbps: input.option(Decoder::small_integer)?,
                    addresses: input.list(|input| input.text()?.parse().ok())?,
                    rates: input.option(|input| {
                        Some(NetworkRates {
                            received: input.integer()?,
                            sent: input.integer()?,
                        })
                    })?,
                    total: input.option(|input| {
                        Some(NetworkTotal {
                            received: input.integer()?,
                            sent: input.integer()?,
                        })
                    })?,
                    chart: TrafficChart::default(),
                })
            })?,
            shares: input.list(|input| {
                Some(NetworkShare {
                    source: input.text()?.to_owned(),
                    volume: decode_volume(input)?,
                })
            })?,
            history_end: 0,
        })
    }

    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let history: NetworkHistory = rebuild_history(&records, |record| Some(record.measured()));
        let (_, mut snapshot) = records.into_iter().next_back()?;
        snapshot.set_history(&history);
        Some(snapshot)
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        self.history_end += dropped;
    }
}

impl Recordable for TrafficHistorySnapshot {
    const NAME: &'static str = "traffic-history";
    const VERSION: u16 = 1;
    /// An adapter takes about 1 KB, and changes little in the meantime.
    const RECORD_EVERY: Duration = Duration::from_secs(10 * 60);

    fn encode(&self, out: &mut Encoder) {
        out.option(self.keeper.as_ref(), |out, keeper| {
            // Without `..`, so that a new field cannot be forgotten here.
            let TrafficKeeper {
                name,
                status,
                updated,
                // What to do about it now is of no use later.
                setup: _,
            } = keeper;
            out.text(name);
            out.text(status.code());
            out.option(updated.map(|time| time.0), Encoder::integer);
        });
        out.list(&self.adapters, |out, adapter| {
            let AdapterTraffic {
                name,
                since,
                hours,
                days,
                months,
            } = adapter;
            out.text(name);
            out.option(since.map(|time| time.0), Encoder::integer);
            for periods in [hours, days, months] {
                out.list(periods, |out, period| {
                    out.integer(period.start.0);
                    out.option(period.traffic, |out, traffic| {
                        out.integer(traffic.received);
                        out.integer(traffic.sent);
                    });
                });
            }
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let periods = |input: &mut Decoder| {
            input.list(|input| {
                Some(TrafficPeriod {
                    start: Timestamp(input.integer()?),
                    traffic: input.option(|input| {
                        Some(NetworkTotal {
                            received: input.integer()?,
                            sent: input.integer()?,
                        })
                    })?,
                })
            })
        };
        Some(Self {
            keeper: input.option(|input| {
                Some(TrafficKeeper {
                    name: input.text()?.to_owned(),
                    status: KeeperStatus::from_code(input.text()?)?,
                    updated: input.option(Decoder::integer)?.map(Timestamp),
                    setup: Vec::new(),
                })
            })?,
            adapters: input.list(|input| {
                Some(AdapterTraffic {
                    name: input.text()?.to_owned(),
                    since: input.option(Decoder::integer)?.map(Timestamp),
                    hours: periods(input)?,
                    days: periods(input)?,
                    months: periods(input)?,
                })
            })?,
        })
    }
}

fn encode_volume(out: &mut Encoder, volume: &Volume) {
    out.text(&volume.mount_point);
    out.text(&volume.filesystem);
    out.option(volume.space, |out, space| {
        out.integer(space.used);
        out.integer(space.available);
        out.integer(space.total);
    });
}

fn decode_volume(input: &mut Decoder) -> Option<Volume> {
    Some(Volume {
        mount_point: input.text()?.to_owned(),
        filesystem: input.text()?.to_owned(),
        space: input.option(|input| {
            Some(VolumeSpace {
                used: input.integer()?,
                available: input.integer()?,
                total: input.integer()?,
            })
        })?,
    })
}

impl Recordable for DockerSnapshot {
    const NAME: &'static str = "docker";
    const VERSION: u16 = 1;
    /// A dozen containers and as many images take about 2 KB per record.
    const RECORD_EVERY: Duration = Duration::from_secs(10);

    fn encode(&self, out: &mut Encoder) {
        out.integer(match self.status {
            DockerStatus::NotInstalled => 0,
            DockerStatus::NotRunning => 1,
            DockerStatus::Denied => 2,
            DockerStatus::Unreachable => 3,
            DockerStatus::Running => 4,
        });
        out.option(self.containers.as_ref(), |out, containers| {
            out.list(containers, |out, container| {
                out.text(&container.id);
                out.text(&container.name);
                out.text(&container.image);
                out.text(&container.image_id);
                out.integer(match container.state {
                    ContainerState::Other => 0,
                    ContainerState::Created => 1,
                    ContainerState::Running => 2,
                    ContainerState::Paused => 3,
                    ContainerState::Restarting => 4,
                    ContainerState::Exited => 5,
                    ContainerState::Removing => 6,
                    ContainerState::Dead => 7,
                });
                out.text(&container.status);
                out.option(container.cpu, Encoder::hundredths);
                out.option(container.memory, Encoder::integer);
            });
        });
        out.option(self.images.as_ref(), |out, images| {
            out.list(images, |out, image| {
                out.text(&image.id);
                out.list(&image.tags, |out, tag| out.text(tag));
                out.integer(image.size);
            });
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let status = match input.integer()? {
            0 => DockerStatus::NotInstalled,
            1 => DockerStatus::NotRunning,
            2 => DockerStatus::Denied,
            3 => DockerStatus::Unreachable,
            4 => DockerStatus::Running,
            _ => return None,
        };
        let container = |input: &mut Decoder| {
            Some(ContainerInfo {
                id: input.text()?.into(),
                name: input.text()?.into(),
                image: input.text()?.into(),
                image_id: input.text()?.into(),
                state: match input.integer()? {
                    0 => ContainerState::Other,
                    1 => ContainerState::Created,
                    2 => ContainerState::Running,
                    3 => ContainerState::Paused,
                    4 => ContainerState::Restarting,
                    5 => ContainerState::Exited,
                    6 => ContainerState::Removing,
                    7 => ContainerState::Dead,
                    _ => return None,
                },
                status: input.text()?.into(),
                cpu: input.option(Decoder::hundredths)?,
                memory: input.option(Decoder::integer)?,
                live: None,
            })
        };
        let image = |input: &mut Decoder| {
            Some(ImageInfo {
                id: input.text()?.into(),
                tags: input.list(|input| input.text().map(Into::into))?,
                size: input.integer()?,
                live: None,
            })
        };
        Some(Self {
            status,
            containers: input.option(|input| input.list(container))?,
            images: input.option(|input| input.list(image))?,
        })
    }

    fn encode_live(&self, out: &mut Encoder) {
        for container in self.containers.iter().flatten() {
            out.option(container.live.as_ref(), |out, live| out.text(&live.id));
        }
        for image in self.images.iter().flatten() {
            out.option(image.live.as_ref(), |out, live| out.text(&live.reference));
        }
    }

    fn decode_live(&mut self, input: &mut Decoder) -> Option<()> {
        for container in self.containers.iter_mut().flatten() {
            container.live = input.option(|input| {
                Some(LiveContainer {
                    id: input.text()?.into(),
                })
            })?;
        }
        for image in self.images.iter_mut().flatten() {
            image.live = input.option(|input| {
                Some(LiveImage {
                    reference: input.text()?.into(),
                })
            })?;
        }
        Some(())
    }
}

impl Recordable for LoadFailureSnapshot {
    const NAME: &'static str = "load-failures";
    const VERSION: u16 = 1;
    /// They rarely change.
    const RECORD_EVERY: Duration = Duration::from_secs(10);

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.collectors, |out, collector| {
            out.text(&collector.collector);
            out.list(&collector.failures, |out, failure| {
                out.text(&failure.what);
                out.text(&failure.source);
                match &failure.cause {
                    FailureCause::Missing => out.integer(0),
                    FailureCause::Denied => out.integer(1),
                    FailureCause::Malformed => out.integer(2),
                    FailureCause::Unsupported => out.integer(3),
                    FailureCause::Other(message) => {
                        out.integer(4);
                        out.text(message);
                    }
                }
            });
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let collectors = input.list(|input| {
            Some(CollectorFailures {
                collector: input.text()?.to_owned().into(),
                failures: input.list(|input| {
                    Some(Failure {
                        what: input.text()?.to_owned().into(),
                        source: input.text()?.to_owned().into(),
                        cause: match input.integer()? {
                            0 => FailureCause::Missing,
                            1 => FailureCause::Denied,
                            2 => FailureCause::Malformed,
                            3 => FailureCause::Unsupported,
                            4 => FailureCause::Other(input.text()?.to_owned()),
                            _ => return None,
                        },
                    })
                })?,
            })
        })?;
        Some(Self { collectors })
    }
}

fn state_letter(state: ProcessState) -> u32 {
    let letter = match state {
        ProcessState::Running => 'R',
        ProcessState::Sleeping => 'S',
        ProcessState::DiskSleep => 'D',
        ProcessState::Stopped => 'T',
        ProcessState::Zombie => 'Z',
        ProcessState::Idle => 'I',
        ProcessState::Other(letter) => letter,
    };
    letter.into()
}

type SeriesKey = (String, String, Vec<(String, String)>);

impl Recordable for ExternalSourcesSnapshot {
    const NAME: &'static str = "external_sources";
    const VERSION: u16 = 1;
    const RECORD_EVERY: Duration = Duration::from_secs(5);
    const LOOKBACK: Duration = Duration::from_secs(300);

    const HAS_CHARTS: bool = true;
    /// Something may have been down for only a few of them.
    const RECORDS_PER_SLOT: usize = 60;

    fn chart_values(&self) -> Vec<(String, f32)> {
        let sources = self.sources.iter();
        sources
            .flat_map(|source| {
                let metrics = source.metrics.iter();
                metrics.filter_map(|metric| {
                    Some((source_line(&source.id, metric), metric.plot_value()?))
                })
            })
            .collect()
    }

    fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
        let mut snapshot = self.clone();
        for source in &mut snapshot.sources {
            for metric in &mut source.metrics {
                let line = source_line(&source.id, metric);
                let samples = if is_status_metric(&metric.name) {
                    charts.lowest(&line)
                } else {
                    charts.means(&line)
                };
                metric.history = samples.unwrap_or_default();
                metric.history_end = charts.end();
            }
        }
        Some(snapshot)
    }

    fn encode(&self, out: &mut Encoder) {
        out.list(&self.sources, |out, source| {
            out.text(&source.id);
            out.text(&source.name);
            out.option(source.preset.as_deref(), Encoder::text);
            out.text(&source.url);
            out.integer(source.interval_secs.into());
            match &source.health {
                SourceHealth::Up {
                    scraped_at,
                    latency_ms,
                    truncated,
                } => {
                    out.integer(0);
                    out.integer(scraped_at.0);
                    out.integer((*latency_ms).into());
                    out.flag(*truncated);
                }
                SourceHealth::Down { scraped_at, reason } => {
                    out.integer(1);
                    out.integer(scraped_at.0);
                    out.text(reason);
                }
                SourceHealth::Disabled => {
                    out.integer(2);
                }
            }
            // The others are only there for their history, which `restore` rebuilds.
            let measured = source.metrics.iter();
            let measured: Vec<_> = measured
                .filter_map(|metric| Some((metric, metric.value?)))
                .collect();
            out.list(&measured, |out, (metric, value)| {
                out.text(&metric.name);
                out.option(metric.help.as_deref(), Encoder::text);
                out.integer(match metric.kind {
                    MetricKind::Counter => 0,
                    MetricKind::Gauge => 1,
                });
                out.list(&metric.labels, |out, (k, v)| {
                    out.text(k);
                    out.text(v);
                });
                out.f64(*value);
                out.option(metric.rate, Encoder::f64);
            });
        });
    }

    fn decode(version: u16, input: &mut Decoder) -> Option<Self> {
        if version != 1 {
            return None;
        }
        let sources = input.list(|input| {
            let id = input.text()?.to_owned();
            let name = input.text()?.to_owned();
            let preset = input.option(|i| i.text().map(str::to_owned))?;
            let url = input.text()?.to_owned();
            let interval_secs = input.small_integer()?;
            let health = match input.integer()? {
                0 => SourceHealth::Up {
                    scraped_at: Timestamp(input.integer()?),
                    latency_ms: input.small_integer()?,
                    truncated: input.flag()?,
                },
                1 => SourceHealth::Down {
                    scraped_at: Timestamp(input.integer()?),
                    reason: input.text()?.to_owned(),
                },
                2 => SourceHealth::Disabled,
                _ => return None,
            };
            let metrics = input.list(|input| {
                let name = input.text()?.to_owned();
                let help = input.option(|i| i.text().map(str::to_owned))?;
                let kind = match input.integer()? {
                    0 => MetricKind::Counter,
                    1 => MetricKind::Gauge,
                    _ => return None,
                };
                let labels = input.list(|i| Some((i.text()?.to_owned(), i.text()?.to_owned())))?;
                let value = Some(input.f64()?);
                let rate = input.option(Decoder::f64)?;
                Some(SourceMetric {
                    name,
                    help,
                    kind,
                    labels,
                    value,
                    rate,
                    history: [].into(),
                    history_end: 0,
                })
            })?;
            Some(SourceReading {
                id,
                name,
                preset,
                url,
                interval_secs,
                health,
                metrics,
            })
        })?;
        Some(Self { sources })
    }

    fn restore(mut records: Vec<(Timestamp, Self)>) -> Option<Self> {
        use std::collections::HashMap;

        let (_, mut latest) = records.pop()?;
        let recorded = records.len();
        let start = recorded.saturating_sub(SOURCE_HISTORY_LEN - 1);
        let mut series_history: HashMap<SeriesKey, Vec<Option<f32>>> = HashMap::new();
        // By source: what it measured when it was last up.
        let mut last_up: HashMap<String, Vec<SourceMetric>> = HashMap::new();

        for (index, (_, snap)) in records.into_iter().skip(start).enumerate() {
            for source in snap.sources {
                for metric in &source.metrics {
                    let key = (
                        source.id.clone(),
                        metric.name.clone(),
                        metric.labels.clone(),
                    );
                    let samples = series_history.entry(key).or_default();
                    // Whatever is missing, as while the source was off or down, is a gap.
                    samples.resize(index, None);
                    samples.push(metric.plot_value());
                }
                match source.health {
                    SourceHealth::Up { .. } => {
                        last_up.insert(source.id, source.metrics);
                    }
                    SourceHealth::Down { .. } => {}
                    // Its charts start over.
                    SourceHealth::Disabled => {
                        last_up.remove(&source.id);
                    }
                }
            }
        }

        let recorded = recorded.min(SOURCE_HISTORY_LEN - 1);
        for source in &mut latest.sources {
            if matches!(source.health, SourceHealth::Down { .. }) {
                let known = last_up.remove(&source.id).unwrap_or_default();
                source.metrics = known.into_iter().map(SourceMetric::unmeasured).collect();
            }
            for metric in &mut source.metrics {
                let key = (
                    source.id.clone(),
                    metric.name.clone(),
                    metric.labels.clone(),
                );
                let mut samples = series_history.remove(&key).unwrap_or_default();
                samples.resize(recorded, None);
                samples.push(metric.plot_value());
                if samples.len() > SOURCE_HISTORY_LEN {
                    let drop_count = samples.len() - SOURCE_HISTORY_LEN;
                    samples.drain(0..drop_count);
                }
                metric.history_end = samples.len() as u64;
                metric.history = samples.into();
            }
            source
                .metrics
                .retain(|metric| metric.value.is_some() || metric.has_history());
        }

        Some(latest)
    }

    fn chart_slots(records: &[(Timestamp, Self)]) -> u64 {
        records.len() as u64
    }

    fn add_dropped_slots(&mut self, dropped: u64) {
        for source in &mut self.sources {
            for metric in &mut source.metrics {
                metric.history_end += dropped;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::*;
    use crate::{
        DiskMetric, GpuMetric, LiveApp, LiveContainer, LiveImage, LiveProcess, MemoryMetric,
        NetworkMetric,
    };

    fn round_trip<T: Recordable>(snapshot: &T) -> T {
        let mut encoder = Encoder::default();
        snapshot.encode(&mut encoder);
        let bytes = encoder.into_bytes();
        for end in 0..bytes.len() {
            let cut = T::decode(T::VERSION, &mut Decoder::new(&bytes[..end]));
            assert!(cut.is_none(), "accepted a record cut at {end}");
        }
        assert!(T::decode(T::VERSION + 1, &mut Decoder::new(&bytes)).is_none());
        T::decode(T::VERSION, &mut Decoder::new(&bytes)).unwrap()
    }

    /// As it reaches who may act on the machine.
    fn live_round_trip<T: Recordable>(snapshot: &T) -> T {
        let mut encoder = Encoder::default();
        snapshot.encode(&mut encoder);
        let recorded = encoder.into_bytes();
        let mut encoder = Encoder::default();
        snapshot.encode_live(&mut encoder);
        let live = encoder.into_bytes();
        let mut decoded = T::decode(T::VERSION, &mut Decoder::new(&recorded)).unwrap();
        for end in 0..live.len() {
            let cut = decoded.decode_live(&mut Decoder::new(&live[..end]));
            assert!(cut.is_none(), "accepted live data cut at {end}");
        }
        decoded.decode_live(&mut Decoder::new(&live)).unwrap();
        decoded
    }

    #[test]
    fn long_charts_take_the_place_of_the_last_minute() {
        const SLOT: Duration = Duration::from_secs(60);
        let mut charts = LongCharts::new::<CpuSnapshot>(SLOT);
        let measured = |total, celsius| {
            let mut cpu = cpu(Some(total));
            cpu.sensors.temperature_celsius = Some(celsius);
            cpu.core_history = vec![CoreHistory {
                id: 1,
                samples: [].into(),
            }];
            cpu
        };
        for (second, usage, celsius) in [(0, 10., 40.), (30, 30., 50.), (125, 80., 60.)] {
            let snapshot = measured(usage, celsius);
            charts.add(Timestamp(second * 1000), snapshot.chart_values());
        }
        let plain = measured(80., 60.);
        let long = plain.with_charts(&charts).unwrap();
        let last = |samples: &[Option<f32>]| samples[samples.len() - 3..].to_vec();
        assert_eq!(long.history.len(), 3, "since the first one");
        assert_eq!(last(&long.history), [Some(20.), None, Some(80.)]);
        let celsius = &long.temperatures.samples;
        assert_eq!(last(celsius), [Some(45.), None, Some(60.)]);
        let watts = &long.power.samples;
        assert_eq!(last(watts), [Some(28.5), None, Some(28.5)]);
        let core = long.core_history.iter().find(|core| core.id == 1).unwrap();
        assert_eq!(last(&core.samples), [Some(99.5), None, Some(99.5)]);
        // What it is now is not an average.
        assert_eq!(long.usage, plain.usage);
    }

    fn cpu(total: Option<f32>) -> CpuSnapshot {
        CpuSnapshot {
            info: CpuInfo {
                model: Some("Chip".into()),
                cores: 1,
                threads: 2,
                vendor: Some("AMD".into()),
                vendor_id: Some("AuthenticAMD".into()),
                architecture: Some("x86_64".into()),
                packages: Some(1),
                family: Some(25),
                model_id: Some(80),
                stepping: Some(0),
                microcode: Some("0xa500012".into()),
                min_mhz: Some(422),
                base_mhz: Some(3800),
                max_mhz: Some(4673),
                scaling_driver: Some("amd-pstate-epp".into()),
                virtualization: Some("AMD-V (SVM)".into()),
                address_bits: Some((48, 48)),
                caches: vec![CpuCache {
                    level: 3,
                    kind: "Unified".into(),
                    size: 16 << 20,
                    instances: 1,
                }],
                extensions: vec!["AVX2".into(), "AES-NI".into()],
            }
            .into(),
            sensors: CpuSensors {
                clocks: vec![CoreClock { id: 1, mhz: 3700. }],
                limit_mhz: Some(4673.82),
                temperature_celsius: None,
                power_watts: Some(28.5),
            },
            usage: total.map(|total| CpuUsage {
                total,
                cores: vec![
                    CoreUsage {
                        id: 1,
                        usage: Some(99.5),
                        asleep: Some(0),
                    },
                    CoreUsage {
                        id: 2,
                        usage: Some(0.),
                        asleep: Some(97),
                    },
                    CoreUsage {
                        id: 3,
                        usage: None,
                        asleep: None,
                    },
                ],
            }),
            history: [].into(),
            core_history: Vec::new(),
            history_end: 0,
            temperatures: SensorSamples::default(),
            power: SensorSamples::default(),
        }
    }

    #[test]
    fn a_cpu_recorded_without_sleep_is_still_understood() {
        let mut old = Encoder::default();
        old.option(Some("Chip"), Encoder::text);
        old.integer(1);
        old.integer(2);
        old.list(&[(1, 3700)], |out, &(id, mhz)| {
            out.integer(id);
            out.integer(mhz);
        });
        old.option(Some(4673.82), Encoder::hundredths);
        old.option(None, Encoder::celsius);
        old.option(Some(12.25), |out, total| {
            out.hundredths(total);
            out.list(&[(1, 99.5)], |out, &(id, usage)| {
                out.integer(id);
                out.hundredths(usage);
            });
        });
        let old = old.into_bytes();
        let mut expected = cpu(Some(12.25));
        expected.sensors.power_watts = None;
        expected.info = CpuInfo {
            model: Some("Chip".into()),
            cores: 1,
            threads: 2,
            ..Default::default()
        }
        .into();
        expected.usage.as_mut().unwrap().cores = vec![CoreUsage {
            id: 1,
            usage: Some(99.5),
            asleep: None,
        }];
        assert_eq!(
            CpuSnapshot::decode(1, &mut Decoder::new(&old)),
            Some(expected)
        );
    }

    #[test]
    fn snapshots_survive_a_round_trip() {
        assert_eq!(round_trip(&cpu(Some(12.25))), cpu(Some(12.25)));
        assert_eq!(round_trip(&cpu(None)), cpu(None));

        let memory = MemorySnapshot {
            total: 1 << 40,
            available: 300,
            cached: 0,
            swap_total: 127,
            swap_free: 128,
            // All different, so that none can be swapped with another.
            details: Some(MemoryDetails {
                free: 1,
                committed: 1 << 41,
                commit_limit: 2,
                active: 3,
                inactive: 4,
                anonymous: 5,
                mapped: 6,
                shared: 7,
                buffers: 8,
                slab_reclaimable: 9,
                slab_unreclaimable: 10,
                page_tables: 11,
                kernel_stacks: 12,
                dirty: 13,
            }),
            info: MemoryInfo {
                slots: Some(4),
                max_capacity: Some(128 << 30),
                modules: vec![
                    MemoryModule {
                        size: 1 << 34,
                        kind: Some("DDR4".into()),
                        speed: Some(3200),
                        max_speed: Some(3600),
                        brand: Some("Brand".into()),
                        part: Some("Part".into()),
                        serial: Some("1234ABCD".into()),
                        form_factor: Some("DIMM".into()),
                        type_detail: Some("Synchronous Unbuffered".into()),
                        rank: Some(2),
                        data_width: Some(64),
                        total_width: Some(72),
                        voltage_mv: Some(1350),
                        timings: Some(MemoryTimings {
                            cas: 16,
                            row_to_column: 18,
                            precharge: 19,
                            active: 38,
                        }),
                    },
                    MemoryModule {
                        size: 1,
                        ..Default::default()
                    },
                ],
                slot_details: vec![
                    MemorySlot {
                        index: 0,
                        locator: Some("DIMM 0".into()),
                        bank_locator: Some("P0 CHANNEL A".into()),
                        form_factor: Some("DIMM".into()),
                        module: Some(MemoryModule {
                            size: 1 << 34,
                            kind: Some("DDR4".into()),
                            speed: Some(3200),
                            max_speed: Some(3600),
                            brand: Some("Brand".into()),
                            part: Some("Part".into()),
                            serial: Some("1234ABCD".into()),
                            form_factor: Some("DIMM".into()),
                            type_detail: Some("Synchronous Unbuffered".into()),
                            rank: Some(2),
                            data_width: Some(64),
                            total_width: Some(72),
                            voltage_mv: Some(1350),
                            timings: Some(MemoryTimings {
                                cas: 16,
                                row_to_column: 18,
                                precharge: 19,
                                active: 38,
                            }),
                        }),
                    },
                    MemorySlot {
                        index: 1,
                        locator: Some("DIMM 1".into()),
                        bank_locator: Some("P0 CHANNEL B".into()),
                        form_factor: Some("DIMM".into()),
                        module: None,
                    },
                ],
            }
            .into(),
            pressure: Some(Pressure {
                some: 12.25,
                full: 0.5,
            }),
            compressed: Some(CompressedMemory {
                original: 14,
                stored: 15,
            }),
            rates: Some(MemoryRates {
                hard_faults: 16,
                swapped_in: 17,
                swapped_out: 18,
            }),
            power_watts: Some(4.75),
            history: Lines::default(),
            history_end: 0,
            power: SensorSamples::default(),
        };
        assert_eq!(round_trip(&memory), memory);
        assert_eq!(
            round_trip(&MemorySnapshot::default()),
            MemorySnapshot::default()
        );

        let process = |pid, parent, cpu, state| ProcessInfo {
            pid,
            parent,
            name: "tmux: ñ".into(),
            cpu,
            rss_bytes: 123_456_789,
            own_bytes: parent.map(|_| 23_456_789),
            state,
            live: None,
        };
        let list = ProcessListSnapshot {
            processes: vec![
                process(1, Some(0), Some(150.5), ProcessState::Running),
                process(u32::MAX, None, None, ProcessState::Other('X')),
            ],
        };
        assert_eq!(round_trip(&list), list);
        let mut live = list.clone();
        live.processes[0].live = Some(LiveProcess { start_time: 5 });
        assert_eq!(round_trip(&live), list, "nobody can act on the past");
        assert_eq!(live_round_trip(&live), live);
    }

    #[test]
    fn processes_of_older_versions_still_decode() {
        let encoded = |parent: Option<u64>| {
            let mut encoder = Encoder::default();
            encoder.integer(2);
            for pid in [7, 8] {
                encoder.integer(pid);
                encoder.text("bash");
                encoder.option(Some(1.5), Encoder::hundredths);
                encoder.integer(100);
                encoder.integer('S'.into());
                if parent.is_some() {
                    encoder.option(parent, Encoder::integer);
                }
            }
            encoder.into_bytes()
        };
        let decoded = |version, parent| {
            let bytes = encoded(parent);
            let list = ProcessListSnapshot::decode(version, &mut Decoder::new(&bytes));
            list.unwrap().processes
        };
        let process = |pid, parent| ProcessInfo {
            pid,
            name: "bash".into(),
            parent,
            cpu: Some(1.5),
            rss_bytes: 100,
            own_bytes: None,
            state: ProcessState::Sleeping,
            live: None,
        };
        assert_eq!(decoded(1, None), [process(7, None), process(8, None)]);
        assert_eq!(
            decoded(2, Some(5)),
            [process(7, Some(5)), process(8, Some(5))]
        );
    }

    #[test]
    fn apps_survive_a_round_trip_without_the_means_to_act_on_them() {
        let measured = AppInfo {
            id: "org.example.App".into(),
            name: "App".into(),
            processes: 2,
            pids: Some(vec![5, 4_194_304]),
            cpu: Some(150.5),
            memory: Some(1 << 33),
            gpu: Some(7.25),
            network: Some(NetworkRates {
                received: 1 << 20,
                sent: 3,
            }),
            live: None,
        };
        let unmeasured = AppInfo {
            id: "other".into(),
            name: "Other".into(),
            processes: 1,
            pids: None,
            cpu: None,
            memory: None,
            gpu: None,
            network: None,
            live: None,
        };
        let recorded = AppListSnapshot {
            apps: vec![measured, unmeasured],
        };
        let mut live = recorded.clone();
        live.apps[0].live = Some(LiveApp {
            processes: vec![(5, 100)],
            paused: false,
        });
        assert_eq!(round_trip(&live), recorded);
        assert_eq!(live_round_trip(&live), live);
    }

    #[test]
    fn apps_recorded_before_their_pids_still_decode() {
        let mut encoder = Encoder::default();
        encoder.integer(1);
        encoder.text("org.example.App");
        encoder.text("App");
        encoder.integer(12);
        encoder.option(Some(1.5), Encoder::hundredths);
        for _ in ["memory", "gpu", "network"] {
            encoder.flag(false);
        }
        let bytes = encoder.into_bytes();
        let list = AppListSnapshot::decode(1, &mut Decoder::new(&bytes)).unwrap();
        let app = AppInfo {
            id: "org.example.App".into(),
            name: "App".into(),
            processes: 12,
            pids: None,
            cpu: Some(1.5),
            memory: None,
            gpu: None,
            network: None,
            live: None,
        };
        assert_eq!(list.apps, [app]);
    }

    fn gpu(address: &str, usage: Option<f32>) -> Gpu {
        Gpu {
            info: GpuInfo {
                name: "Card".into(),
                address: address.into(),
                integrated: Some(false),
                brand: Some("AMD".into()),
                driver: Some("amdgpu".into()),
                vendor_id: Some(0x1002),
                device_id: Some(0x1638),
                subsystem_vendor_id: Some(0x1002),
                subsystem_device_id: Some(0x1636),
                subsystem_vendor: Some("AMD".into()),
                revision: Some(0xc8),
                vbios: Some("13-CEZANNE-019".into()),
                boot_vga: Some(true),
            }
            .into(),
            readings: GpuReadings {
                usage,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn graphics_cards_survive_a_round_trip() {
        // All different, so that none can be swapped with another.
        let full = Gpu {
            pcie: Some(PcieLinks {
                current: PcieLink {
                    speed: 2.5,
                    lanes: 8,
                },
                max: PcieLink {
                    speed: 16.,
                    lanes: 16,
                },
            }),
            readings: GpuReadings {
                usage: Some(1.5),
                engines: Some(GpuEngines {
                    render: 2.5,
                    compute: 3.5,
                    copy: 4.5,
                    video: VideoUsage::Separate {
                        decode: 5.5,
                        encode: 6.5,
                    },
                }),
                vram: Some(GpuMemory {
                    used: 7,
                    total: 1 << 34,
                }),
                vram_kind: Some(VramKind::Gddr6),
                shared: Some(GpuMemory { used: 9, total: 10 }),
                clocks: GpuClocks {
                    core_mhz: Some(11.),
                    core_limit_mhz: Some(12.),
                    memory_mhz: Some(13.),
                },
                temperature_celsius: None,
                power_watts: Some(47.25),
            },
            ..gpu("a", None)
        };
        let mut combined = full.clone();
        combined.readings.engines.as_mut().unwrap().video = VideoUsage::Combined(14.5);
        let asleep = Gpu {
            asleep: true,
            ..Default::default()
        };
        let snapshot = GpuSnapshot {
            gpus: vec![full, combined, asleep],
            history_end: 0,
        };
        assert_eq!(round_trip(&snapshot), snapshot);
        assert_eq!(round_trip(&GpuSnapshot::default()), GpuSnapshot::default());
    }

    #[test]
    fn every_kind_of_memory_survives() {
        for kind in VramKind::ALL {
            let mut gpu = gpu("a", None);
            gpu.readings.vram_kind = Some(kind);
            let snapshot = GpuSnapshot {
                gpus: vec![gpu],
                history_end: 0,
            };
            assert_eq!(round_trip(&snapshot), snapshot);
        }
    }

    #[test]
    fn graphics_cards_recorded_before_the_kind_of_memory_still_decode() {
        let mut old = Encoder::default();
        old.integer(1); // 1 GPU
        old.text("Card");
        old.text("a");
        old.option(Some(false), Encoder::flag);
        old.flag(false); // asleep
        old.option(None::<PcieLinks>, encode_links);
        old.option(Some(50.), Encoder::hundredths);
        old.option(None::<GpuEngines>, |_, _| {});
        old.option(None::<GpuMemory>, |_, _| {});
        old.option(None::<GpuMemory>, |_, _| {});
        old.option(None, Encoder::hundredths);
        old.option(None, Encoder::hundredths);
        old.option(None, Encoder::hundredths);
        old.option(None, Encoder::celsius);
        let old = old.into_bytes();
        let expected = GpuSnapshot {
            gpus: vec![Gpu {
                info: GpuInfo {
                    name: "Card".into(),
                    address: "a".into(),
                    integrated: Some(false),
                    ..Default::default()
                }
                .into(),
                readings: GpuReadings {
                    usage: Some(50.),
                    ..Default::default()
                },
                ..Default::default()
            }],
            history_end: 0,
        };
        assert_eq!(
            GpuSnapshot::decode(1, &mut Decoder::new(&old)),
            Some(expected)
        );
    }

    #[test]
    fn each_graphics_card_gets_its_own_chart_back() {
        let at = |seconds: u64| Timestamp(seconds * 1000);
        let snapshot = |gpus| GpuSnapshot {
            gpus,
            history_end: 0,
        };
        let restored = GpuSnapshot::restore(vec![
            (at(0), snapshot(vec![gpu("a", Some(10.))])),
            // Another card appears, before the first one.
            (
                at(1),
                snapshot(vec![gpu("0", Some(50.)), gpu("a", Some(20.))]),
            ),
            // Not recording for a while.
            (at(30), snapshot(vec![gpu("0", None), gpu("a", Some(30.))])),
        ])
        .unwrap();
        let usage = |gpu: usize| restored.gpus[gpu].history.get(GpuMetric::Usage).unwrap();
        assert_eq!(**usage(0), [None, Some(50.), None, None]);
        assert_eq!(**usage(1), [Some(10.), Some(20.), None, Some(30.)]);
        assert_eq!(restored.gpus[0].history.get(GpuMetric::Copy), None);
        assert_eq!(restored.history_end, 4);
    }

    fn disk(name: &str, busy: Option<f32>) -> Disk {
        let traffic = DiskTraffic {
            bytes: 0,
            requests: 0.,
            latency: None,
        };
        Disk {
            info: DiskInfo {
                name: name.into(),
                ..Default::default()
            }
            .into(),
            activity: busy.map(|busy| DiskActivity {
                busy,
                reads: traffic,
                writes: traffic,
                queue: 0.,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn disks_survive_a_round_trip() {
        // All different, so that none can be swapped with another.
        let full = Disk {
            info: DiskInfo {
                name: "nvme0n1".into(),
                model: Some("Disk".into()),
                size: 1 << 40,
                kind: Some(DiskKind::Ssd),
                connection: Some(DiskConnection::Nvme),
                removable: true,
            }
            .into(),
            activity: Some(DiskActivity {
                busy: 1.5,
                reads: DiskTraffic {
                    bytes: 1 << 33,
                    requests: 2.5,
                    latency: Some(0.25),
                },
                writes: DiskTraffic {
                    bytes: 3,
                    requests: 4.5,
                    latency: None,
                },
                queue: 5.5,
            }),
            volumes: vec![
                Volume {
                    mount_point: "/run/media/ñ".into(),
                    filesystem: "ext4".into(),
                    space: Some(VolumeSpace {
                        used: 6,
                        available: 7,
                        total: 8,
                    }),
                },
                Volume {
                    mount_point: "/".into(),
                    filesystem: "btrfs".into(),
                    space: None,
                },
            ],
            history: Lines::default(),
        };
        let mut disks = vec![full, disk("sda", None)];
        for kind in DiskKind::ALL {
            for connection in DiskConnection::ALL {
                let mut disk = disk("sdb", None);
                let info = DiskInfo {
                    kind: Some(kind),
                    connection: Some(connection),
                    ..(*disk.info).clone()
                };
                disk.info = info.into();
                disks.push(disk);
            }
        }
        let snapshot = DiskSnapshot {
            disks,
            pressure: Some(Pressure {
                some: 9.5,
                full: 10.5,
            }),
            history_end: 0,
        };
        assert_eq!(round_trip(&snapshot), snapshot);
        let empty = DiskSnapshot::default();
        assert_eq!(round_trip(&empty), empty);
    }

    #[test]
    fn each_disk_gets_its_own_chart_back() {
        let at = |seconds: u64| Timestamp(seconds * 1000);
        let snapshot = |disks| DiskSnapshot {
            disks,
            ..Default::default()
        };
        let mut replaced = disk("sda", Some(90.));
        replaced.info = DiskInfo {
            size: 1,
            ..(*replaced.info).clone()
        }
        .into();
        let restored = DiskSnapshot::restore(vec![
            (at(0), snapshot(vec![replaced])),
            (at(1), snapshot(vec![disk("sda", Some(10.))])),
            // Not recording for a while.
            (
                at(30),
                snapshot(vec![disk("nvme0n1", None), disk("sda", Some(20.))]),
            ),
        ])
        .unwrap();
        let busy = |disk: usize| restored.disks[disk].history.get(DiskMetric::Busy);
        assert_eq!(busy(0), None, "never measured");
        assert_eq!(**busy(1).unwrap(), [None, Some(10.), None, Some(20.)]);
        assert_eq!(restored.history_end, 4);
    }

    #[test]
    fn solid_state_disks_survive_a_round_trip() {
        // All different, so that none can be swapped with another. The temperatures are exact in
        // hundredths of a kelvin.
        let link = |speed, lanes| PcieLink { speed, lanes };
        let full = Ssd {
            info: SsdInfo {
                name: "nvme0n1".into(),
                firmware: Some("1.0".into()),
                temperature_limit_celsius: None,
            }
            .into(),
            temperature_celsius: None,
            temperatures: SensorSamples::default(),
            pcie: Some(PcieLinks {
                current: link(8., 2),
                max: link(16., 4),
            }),
            health: Some(SsdHealth {
                updated: Some(Timestamp(1 << 40)),
                warnings: SsdWarning::ALL.into(),
                wear: Some(105.),
                spare: Some(99.),
                read: Some(1 << 47),
                written: Some(1),
                hours_on: Some(2),
                power_cycles: Some(3),
                unsafe_shutdowns: Some(4),
                media_errors: Some(5),
            }),
        };
        let unknown = Ssd {
            health: Some(SsdHealth::default()),
            ..Default::default()
        };
        let snapshot = SsdSnapshot {
            ssds: vec![full, unknown, Ssd::default()],
        };
        assert_eq!(round_trip(&snapshot), snapshot);

        let mut warm = Ssd {
            temperature_celsius: Some(28.),
            ..Default::default()
        };
        Arc::make_mut(&mut warm.info).temperature_limit_celsius = Some(84.);
        let restored = round_trip(&SsdSnapshot { ssds: vec![warm] }).ssds.remove(0);
        assert!((restored.temperature_celsius.unwrap() - 28.).abs() < 0.01);
        assert!((restored.info.temperature_limit_celsius.unwrap() - 84.).abs() < 0.01);
    }

    /// Records `snapshots`, so many seconds after the start, and restores the last one.
    fn recorded<T: Recordable>(snapshots: Vec<(u64, T)>) -> T {
        let record = |(seconds, snapshot): (u64, T)| {
            let mut encoder = Encoder::default();
            snapshot.encode(&mut encoder);
            let bytes = encoder.into_bytes();
            let decoded = T::decode(T::VERSION, &mut Decoder::new(&bytes)).unwrap();
            (Timestamp(seconds * 1000), decoded)
        };
        T::restore(snapshots.into_iter().map(record).collect()).unwrap()
    }

    fn rounded(temperatures: &SensorSamples) -> Vec<Option<f32>> {
        let samples = temperatures.samples.iter();
        samples.map(|sample| sample.map(f32::round)).collect()
    }

    #[test]
    fn the_temperatures_get_their_charts_back() {
        let warm_cpu = |celsius| {
            let mut cpu = cpu(Some(1.));
            cpu.sensors.temperature_celsius = celsius;
            cpu
        };
        // With a pause in the recording at the end, and nothing measured before it.
        let restored = recorded(vec![
            (0, warm_cpu(Some(40.))),
            (1, warm_cpu(Some(41.))),
            (2, warm_cpu(None)),
            (30, warm_cpu(Some(50.))),
        ]);
        let expected = [Some(40.), Some(41.), None, None, Some(50.)];
        assert_eq!(rounded(&restored.temperatures), expected);
        assert_eq!(restored.temperatures.end, 5);

        let warm_gpus = |a, b| {
            let gpus = [("a", a), ("b", b)].map(|(address, celsius)| {
                let mut gpu = gpu(address, None);
                gpu.readings.temperature_celsius = celsius;
                gpu
            });
            GpuSnapshot {
                gpus: gpus.into(),
                history_end: 0,
            }
        };
        let restored = recorded(vec![
            (0, warm_gpus(Some(60.), None)),
            (1, warm_gpus(Some(61.), None)),
        ]);
        let [a, b] = &restored.gpus[..] else {
            panic!("two cards")
        };
        assert_eq!(rounded(&a.temperatures), [Some(60.), Some(61.)]);
        assert!(!b.temperatures.is_known());

        let warm_ssd = |celsius| {
            let mut ssd = Ssd {
                temperature_celsius: Some(celsius),
                ..Default::default()
            };
            Arc::make_mut(&mut ssd.info).temperature_limit_celsius = Some(84.);
            SsdSnapshot { ssds: vec![ssd] }
        };
        let restored = recorded(vec![
            (0, warm_ssd(30.)),
            (5, warm_ssd(31.)),
            (30, warm_ssd(35.)),
        ]);
        let expected = [Some(30.), Some(31.), None, Some(35.)];
        assert_eq!(rounded(&restored.ssds[0].temperatures), expected);
    }

    #[test]
    fn the_system_survives_a_round_trip() {
        // All different, so that none can be swapped with another.
        let full = SystemSnapshot {
            info: SystemInfo {
                host_name: Some("host".into()),
                os: Some("Linux 1".into()),
                kernel: Some("7.3".into()),
                architecture: Some("x86_64".into()),
                desktop: Some("GNOME".into()),
                session: Some("Wayland".into()),
                chassis: Some(Chassis::Laptop),
                model: Some("Model".into()),
                board: Some("Board".into()),
                board_vendor: Some("MSI".into()),
                board_model: Some("A520M-A PRO".into()),
                board_version: Some("1.0".into()),
                sys_vendor: Some("MSI".into()),
                product_name: Some("MS-7C96".into()),
                product_version: Some("1.0".into()),
                product_family: Some("Desktop".into()),
                chassis_vendor: Some("MSI".into()),
                chassis_version: Some("1.0".into()),
                chipset: Some("AMD A520 Series Chipset".into()),
                pci_devices_count: Some(24),
                firmware: FirmwareInfo {
                    vendor: Some("Vendor".into()),
                    version: Some("1.G0".into()),
                    release: Some("5.17".into()),
                    date: Some("2023-10-16".into()),
                    uefi: true,
                    secure_boot: Some(false),
                },
            }
            .into(),
            uptime: Some(191_078),
            load: Some(LoadAverage {
                one: 5.25,
                five: 3.5,
                fifteen: 0.,
            }),
            displays: vec![
                Display {
                    connector: "HDMI-A-1".into(),
                    name: Some("Screen".into()),
                    resolution: Some((1920, 1080)),
                    diagonal_inches: Some(27.25),
                },
                Display::default(),
            ],
            batteries: BatteryState::ALL
                .map(|state| Battery {
                    name: "BAT0".into(),
                    charge: Some(80.),
                    state: Some(state),
                    health: Some(91.5),
                    cycles: Some(312),
                    power_watts: Some(12.25),
                })
                .into(),
        };
        assert_eq!(round_trip(&full), full);
        let empty = SystemSnapshot::default();
        assert_eq!(round_trip(&empty), empty);
        for chassis in Chassis::ALL {
            let mut snapshot = empty.clone();
            Arc::make_mut(&mut snapshot.info).chassis = Some(chassis);
            assert_eq!(round_trip(&snapshot), snapshot);
        }
    }

    #[test]
    fn the_network_survives_a_round_trip() {
        let adapter = |kind| NetworkAdapter {
            info: NetworkAdapterInfo {
                name: "enp34s0".into(),
                model: Some("Card".into()),
                kind,
            }
            .into(),
            connected: true,
            link_mbps: Some(1000),
            addresses: vec!["192.168.1.2".parse().unwrap(), "fd7a::1".parse().unwrap()],
            rates: Some(NetworkRates {
                received: 1,
                sent: 1 << 30,
            }),
            total: Some(NetworkTotal {
                received: 1 << 40,
                sent: 2,
            }),
            chart: TrafficChart::default(),
        };
        let mut adapters: Vec<_> = AdapterKind::ALL.into_iter().map(adapter).collect();
        adapters.push(NetworkAdapter::default());
        let share = |space| NetworkShare {
            source: "nas:/media".into(),
            volume: Volume {
                mount_point: "/mnt/ñ".into(),
                filesystem: "nfs4".into(),
                space,
            },
        };
        let space = VolumeSpace {
            used: 1,
            available: 2,
            total: 3,
        };
        let snapshot = NetworkSnapshot {
            adapters,
            shares: vec![share(Some(space)), share(None)],
            history_end: 0,
        };
        assert_eq!(round_trip(&snapshot), snapshot);
        let empty = NetworkSnapshot::default();
        assert_eq!(round_trip(&empty), empty);
    }

    #[test]
    fn the_chart_of_an_adapter_is_rebuilt() {
        let busy = |received: Option<u64>| {
            let mut adapter = NetworkAdapter {
                rates: received.map(|received| NetworkRates { received, sent: 0 }),
                ..Default::default()
            };
            Arc::make_mut(&mut adapter.info).name = "eth0".into();
            NetworkSnapshot {
                adapters: vec![adapter],
                ..Default::default()
            }
        };
        let restored = recorded(vec![
            (0, busy(None)),
            (1, busy(Some(1 << 20))),
            (2, busy(Some(1 << 19))),
            (30, busy(Some(0))),
        ]);
        let chart = &restored.adapters[0].chart;
        assert_eq!(chart.top, 1 << 20);
        let received = chart.lines.get(NetworkMetric::Received).unwrap();
        assert_eq!(**received, [None, Some(100.), Some(50.), None, Some(0.)]);
    }

    #[test]
    fn the_traffic_history_survives_a_round_trip_without_what_to_do_now() {
        let period = |start, traffic| TrafficPeriod {
            start: Timestamp(start),
            traffic,
        };
        let used = |received| {
            Some(NetworkTotal {
                received,
                sent: 1 << 40,
            })
        };
        let mut snapshot = TrafficHistorySnapshot {
            keeper: None,
            adapters: vec![
                AdapterTraffic {
                    name: "eth0".into(),
                    since: Some(Timestamp(1)),
                    hours: vec![period(1, used(1)), period(2, None)],
                    days: vec![period(3, used(2))],
                    months: vec![period(4, used(3))],
                },
                AdapterTraffic::default(),
            ],
        };
        assert_eq!(round_trip(&snapshot), snapshot);
        for status in KeeperStatus::ALL {
            snapshot.keeper = Some(TrafficKeeper {
                name: "vnStat".into(),
                status,
                updated: Some(Timestamp(5)),
                setup: Vec::new(),
            });
            assert_eq!(round_trip(&snapshot), snapshot);
        }
        let expected = snapshot.clone();
        snapshot.keeper.as_mut().unwrap().setup = vec!["install it".into()];
        assert_eq!(round_trip(&snapshot), expected);
    }

    #[test]
    fn docker_survives_a_round_trip_without_the_means_to_act_on_it() {
        let container = |state| ContainerInfo {
            id: "3c8ca5693ebd".into(),
            name: "db".into(),
            image: "postgres:17-alpine".into(),
            image_id: "742f40ea20b9".into(),
            state,
            status: "Up 2 days (healthy)".into(),
            cpu: Some(150.5),
            memory: Some(1 << 33),
            live: None,
        };
        let image = |tags: &[&str]| ImageInfo {
            id: "742f40ea20b9".into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            size: 423_992_938,
            live: None,
        };
        let stopped = ContainerInfo {
            cpu: None,
            memory: None,
            ..container(ContainerState::Exited)
        };
        let recorded = DockerSnapshot {
            status: DockerStatus::Running,
            containers: Some(vec![container(ContainerState::Running), stopped]),
            images: Some(vec![
                image(&["postgres:17-alpine", "db:latest"]),
                image(&[]),
            ]),
        };
        let mut live = recorded.clone();
        live.containers.as_mut().unwrap()[0].live = Some(LiveContainer { id: "all".into() });
        live.images.as_mut().unwrap()[0].live = Some(LiveImage {
            reference: "postgres:17-alpine".into(),
        });
        assert_eq!(round_trip(&live), recorded);
        assert_eq!(live_round_trip(&live), live);

        for state in [
            ContainerState::Created,
            ContainerState::Running,
            ContainerState::Paused,
            ContainerState::Restarting,
            ContainerState::Exited,
            ContainerState::Removing,
            ContainerState::Dead,
            ContainerState::Other,
        ] {
            let snapshot = DockerSnapshot {
                containers: Some(vec![container(state)]),
                ..recorded.clone()
            };
            assert_eq!(round_trip(&snapshot), snapshot);
        }
        for status in [
            DockerStatus::NotInstalled,
            DockerStatus::NotRunning,
            DockerStatus::Denied,
            DockerStatus::Unreachable,
            DockerStatus::Running,
        ] {
            let snapshot = DockerSnapshot {
                status,
                containers: None,
                images: None,
            };
            assert_eq!(round_trip(&snapshot), snapshot);
        }
    }

    #[test]
    fn load_failures_survive_a_round_trip() {
        let causes = [
            FailureCause::Missing,
            FailureCause::Denied,
            FailureCause::Malformed,
            FailureCause::Unsupported,
            FailureCause::Other("No such device".into()),
        ];
        let failure = |cause| Failure {
            what: "Speed".into(),
            source: "/sys/speed".into(),
            cause,
        };
        let snapshot = LoadFailureSnapshot {
            collectors: vec![
                CollectorFailures {
                    collector: "cpu".into(),
                    failures: Vec::new(),
                },
                CollectorFailures {
                    collector: "memory".into(),
                    failures: causes.map(failure).into(),
                },
            ],
        };
        assert_eq!(round_trip(&snapshot), snapshot);
    }

    #[test]
    fn negative_temperatures_survive() {
        let mut snapshot = cpu(None);
        snapshot.sensors.temperature_celsius = Some(-10.);
        let restored = round_trip(&snapshot).sensors.temperature_celsius.unwrap();
        assert!((restored + 10.).abs() < 0.01);
    }

    #[test]
    fn the_cpu_chart_is_rebuilt_from_earlier_records() {
        let at = |seconds: u64| Timestamp(seconds * 1000);
        let restored = CpuSnapshot::restore(vec![
            (at(0), cpu(Some(10.))),
            (at(1), cpu(Some(20.))),
            // Not recording for a while.
            (at(30), cpu(Some(30.))),
        ])
        .unwrap();
        assert_eq!(restored.usage.unwrap().total, 30.);
        assert_eq!(*restored.history, [Some(10.), Some(20.), None, Some(30.)]);
        assert_eq!(restored.core_history[0].id, 1);
        assert_eq!(restored.core_history[0].samples.len(), 4);
        let power = [Some(28.5), Some(28.5), None, Some(28.5)];
        assert_eq!(*restored.power.samples, power);
    }

    #[test]
    fn what_was_recorded_before_the_power_still_decodes() {
        /// `powers` is how many come last, each a single byte when it is not known.
        fn before_the_power<T: Recordable>(snapshot: &T, powers: usize) -> T {
            let mut encoder = Encoder::default();
            snapshot.encode(&mut encoder);
            let bytes = encoder.into_bytes();
            let old = &bytes[..bytes.len() - powers];
            T::decode(T::VERSION - 1, &mut Decoder::new(old)).unwrap()
        }
        let mut cpu = cpu(Some(10.));
        cpu.sensors.power_watts = None;
        let decoded = before_the_power(&cpu, 1);
        assert_eq!((decoded.sensors, decoded.info), (cpu.sensors, cpu.info));
        let memory = MemorySnapshot {
            total: 100,
            ..Default::default()
        };
        assert_eq!(before_the_power(&memory, 1), memory);
        let system = SystemSnapshot {
            batteries: vec![Battery::default(), Battery::default()],
            ..Default::default()
        };
        assert_eq!(before_the_power(&system, 2), system);
    }

    #[test]
    fn memory_recorded_before_the_details_still_decodes() {
        let mut encoder = Encoder::default();
        for bytes in [1000, 400, 300, 200, 100] {
            encoder.integer(bytes);
        }
        let bytes = encoder.into_bytes();
        let memory = MemorySnapshot::decode(1, &mut Decoder::new(&bytes)).unwrap();
        assert_eq!((memory.used(), memory.swap_used()), (600, 100));
        assert_eq!(memory.details, None);
    }

    #[test]
    fn memory_recorded_before_the_hardware_still_decodes() {
        let mut encoder = Encoder::default();
        for value in [1000, 400, 300, 200, 100, 1].into_iter().chain(1..=14) {
            encoder.integer(value);
        }
        let bytes = encoder.into_bytes();
        let memory = MemorySnapshot::decode(2, &mut Decoder::new(&bytes)).unwrap();
        let details = memory.details.unwrap();
        assert_eq!((details.free, details.dirty), (1, 14));
        assert_eq!(*memory.info, MemoryInfo::default());
        assert_eq!((memory.pressure, memory.rates), (None, None));
    }

    #[test]
    fn the_memory_chart_is_rebuilt_from_earlier_records() {
        let at = |seconds: u64| Timestamp(seconds * 1000);
        let used = |used: u64| MemorySnapshot {
            total: 100,
            available: 100 - used,
            power_watts: (used != 20).then_some(4.),
            ..Default::default()
        };
        let restored = MemorySnapshot::restore(vec![
            (at(0), used(10)),
            (at(1), used(20)),
            // Not recording for a while.
            (at(30), used(30)),
        ])
        .unwrap();
        assert_eq!(restored.used(), 30);
        let ram = restored.history.get(MemoryMetric::Ram).unwrap();
        assert_eq!(**ram, [Some(10.), Some(20.), None, Some(30.)]);
        assert_eq!(restored.history_end, 4);
        assert_eq!(*restored.power.samples, [Some(4.), None, None, Some(4.)]);
    }

    #[test]
    fn external_sources_round_trip_and_restore_history() {
        let make_snap = |ts_ms: u64, val: f64, rate: Option<f64>| ExternalSourcesSnapshot {
            sources: vec![SourceReading {
                id: "pg".into(),
                name: "PostgreSQL".into(),
                preset: Some("postgres".into()),
                url: "http://127.0.0.1:9187/metrics".into(),
                interval_secs: 5,
                health: SourceHealth::Up {
                    scraped_at: Timestamp(ts_ms),
                    latency_ms: 4,
                    truncated: false,
                },
                metrics: vec![
                    SourceMetric {
                        name: "pg_up".into(),
                        help: Some("Whether postgres is up".into()),
                        kind: MetricKind::Gauge,
                        labels: vec![],
                        value: Some(1.0),
                        rate: None,
                        history: [].into(),
                        history_end: 0,
                    },
                    SourceMetric {
                        name: "pg_stat_database_xact_commit".into(),
                        help: None,
                        kind: MetricKind::Counter,
                        labels: vec![("datname".into(), "app".into())],
                        value: Some(val),
                        rate,
                        history: [].into(),
                        history_end: 0,
                    },
                ],
            }],
        };

        let original = make_snap(10_000, 1234.5, Some(12.5));
        let mut enc = Encoder::default();
        original.encode(&mut enc);
        let bytes = enc.into_bytes();
        let decoded = ExternalSourcesSnapshot::decode(
            ExternalSourcesSnapshot::VERSION,
            &mut Decoder::new(&bytes),
        )
        .unwrap();
        assert_eq!(decoded, original);

        let restored = ExternalSourcesSnapshot::restore(vec![
            (Timestamp(1_000), make_snap(1_000, 100.0, None)),
            (Timestamp(6_000), make_snap(6_000, 150.0, Some(10.0))),
            (Timestamp(11_000), make_snap(11_000, 225.0, Some(15.0))),
        ])
        .unwrap();
        let counter = &restored.sources[0].metrics[1];
        assert_eq!(*counter.history, [None, Some(10.0), Some(15.0)]);
        assert_eq!(counter.history_end, 3);

        // While the source was down, there is a gap.
        let mut down = make_snap(6_000, 0.0, None);
        down.sources[0].metrics.clear();
        let restored = ExternalSourcesSnapshot::restore(vec![
            (Timestamp(1_000), make_snap(1_000, 100.0, Some(5.0))),
            (Timestamp(6_000), down),
            (Timestamp(11_000), make_snap(11_000, 225.0, Some(15.0))),
        ])
        .unwrap();
        let counter = &restored.sources[0].metrics[1];
        assert_eq!(*counter.history, [Some(5.0), None, Some(15.0)]);

        // What it measured before it went down is still there to see, but has no value now.
        let down = |ts_ms: u64| {
            let mut down = make_snap(ts_ms, 0.0, None);
            down.sources[0].metrics.clear();
            down.sources[0].health = SourceHealth::Down {
                scraped_at: Timestamp(ts_ms),
                reason: "refused".into(),
            };
            down
        };
        let restored = ExternalSourcesSnapshot::restore(vec![
            (Timestamp(1_000), make_snap(1_000, 100.0, Some(5.0))),
            (Timestamp(6_000), down(6_000)),
            (Timestamp(11_000), down(11_000)),
        ])
        .unwrap();
        let counter = &restored.sources[0].metrics[1];
        assert_eq!(*counter.history, [Some(5.0), None, None]);
        assert_eq!((counter.value, counter.rate), (None, None));
        // It is not recorded again: each record has only what was measured then.
        assert!(round_trip(&restored).sources[0].metrics.is_empty());
        let long_gone = ExternalSourcesSnapshot::restore(vec![(Timestamp(1), down(1))]);
        assert!(long_gone.unwrap().sources[0].metrics.is_empty());
    }
}
