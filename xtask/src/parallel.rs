//! Scénarios exécutés en parallèle : nombre de tâches, ordre de lancement
//! et compte rendu dans l'ordre demandé, quel que soit l'ordre de fin.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

/// Variable d'environnement du nombre de scénarios exécutés en même temps.
pub const ENV_TEST_JOBS: &str = "BASALTE_TEST_JOBS";

/// Plafond du nombre de tâches par défaut. Mesuré en 0.3.5 sur 16 cœurs
/// (suite de 37 scénarios, avec KVM / sans KVM) : 8 tâches 18,0 s /
/// 14,7 s, 16 tâches 12,9 s / 10,5 s, 32 tâches 10,8 s / 10,0 s, 48
/// tâches 11,7 s / 10,5 s. Au-delà de 32, rien de gagné : la suite dure
/// alors le temps de son plus long scénario.
pub const MAX_DEFAULT_JOBS: usize = 32;

/// Mémoire de l'hôte qu'une machine virtuelle de `memory_mib` Mio peut
/// prendre : sa mémoire entière (un scénario comme `oom` la touche toute)
/// et 128 Mio pour QEMU et OVMF. Mesuré en 0.3.5 : 170 Mio au plus par
/// machine de 256 Mio pendant la suite (RSS), la marge est large.
pub const fn vm_footprint_mib(memory_mib: u64) -> u64 {
    memory_mib + 128
}

/// Nombre de scénarios exécutés en même temps par défaut : deux par cœur
/// (`cores`, `None` si inconnu : un seul scénario), au plus autant de
/// machines de `vm_mib` Mio que la mémoire disponible `available_mib` en
/// contient (`None` si inconnue : pas de borne), au plus
/// [`MAX_DEFAULT_JOBS`], au moins un.
///
/// Une machine virtuelle passe l'essentiel de son temps à attendre (délais
/// de grâce, compte à rebours, touches), avec KVM comme en émulation (TCG).
/// Mesuré en 0.2.17 (suite de 29 scénarios, durée totale, la machine
/// réduite par `taskset` à 2 puis 4 cœurs, avec KVM / sans KVM) :
///
/// | tâches | 2 cœurs        | 4 cœurs        |
/// |--------|----------------|----------------|
/// | 1      | 91,1 s / 75,6 s | 90,7 s / 76,4 s |
/// | 2      | 49,4 s / 38,9 s | 47,4 s / 38,8 s |
/// | 4      | 27,8 s / 26,8 s | 26,1 s / 21,9 s |
/// | 6      | 23,6 s / 24,8 s | 20,7 s / 18,3 s |
/// | 8      | 21,5 s / 25,2 s | 17,5 s / 16,7 s |
///
/// Sans KVM, le gain s'arrête vers trois tâches par cœur (sur 2 cœurs,
/// 8 tâches ne font pas mieux que 6) ; deux par cœur en prennent presque
/// tout en laissant de la marge aux scénarios sensibles au temps. L'ancienne
/// règle (la moitié des cœurs) donnait une seule tâche sur 2 cœurs, quatre
/// fois plus lente. Suite stable à cette règle : 5 exécutions de suite dans
/// chacune des quatre configurations, toutes vertes. La borne de mémoire
/// évite qu'un hôte de beaucoup de cœurs et de peu de mémoire ne pagine
/// (32 machines de 256 Mio et plus sur un hôte de 16 Gio).
pub fn default_jobs(cores: Option<NonZeroUsize>, available_mib: Option<u64>, vm_mib: u64) -> usize {
    let Some(cores) = cores else {
        return 1;
    };
    let by_memory = available_mib.map_or(usize::MAX, |mib| {
        usize::try_from(mib / vm_mib.max(1)).unwrap_or(usize::MAX)
    });
    (2 * cores.get()).min(by_memory).clamp(1, MAX_DEFAULT_JOBS)
}

/// Mémoire disponible de l'hôte, en Mio, lue dans le texte de
/// `/proc/meminfo` (ligne `MemAvailable: <n> kB`) ; `None` si la ligne
/// manque ou ne se lit pas.
pub fn mem_available_mib(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let kib = line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()?;
    Some(kib / 1024)
}

/// [`default_jobs`] pour cet hôte : cœurs de `available_parallelism`,
/// mémoire de `/proc/meminfo`, machines de `memory_mib` Mio.
pub fn host_default_jobs(memory_mib: u64) -> usize {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok();
    default_jobs(
        thread::available_parallelism().ok(),
        meminfo.as_deref().and_then(mem_available_mib),
        vm_footprint_mib(memory_mib),
    )
}

/// Nombre de tâches lu dans `raw`, valeur de `source` (`--jobs` ou
/// `BASALTE_TEST_JOBS`) : un nombre entier supérieur à zéro, écrit en
/// chiffres seuls ; toute autre valeur est une erreur qui la cite.
pub fn parse_jobs(source: &str, raw: &str) -> Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(jobs) if jobs > 0 && raw.bytes().all(|b| b.is_ascii_digit()) => Ok(jobs),
        _ => Err(format!(
            "{source} vaut « {raw} » : un nombre entier de tâches supérieur à \
             zéro est attendu (1 : un scénario à la fois)"
        )),
    }
}

/// Ordre de lancement des scénarios, par leurs indices dans la sélection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    /// Scénarios marqués `serial`, dans l'ordre de la sélection : chacun
    /// tourne seul, avant tous les autres.
    pub serial: Vec<usize>,
    /// Les lents, dans l'ordre de la sélection, après les `serial` : chacun
    /// lancé aussitôt, à côté des tâches, sans en occuper une. Mesuré : le
    /// scénario lent `watchdog` passe l'essentiel de son temps à attendre
    /// (330 s) ; pendant cette attente, QEMU consomme 0 % d'un cœur avec
    /// KVM et 1,6 % sans KVM.
    pub beside: Vec<usize>,
    /// Les autres, répartis entre les tâches dans l'ordre de la sélection.
    pub parallel: Vec<usize>,
}

/// Ordre de lancement de scénarios décrits, dans l'ordre de la sélection,
/// par `(lent, serial)`. Un scénario `serial` reste seul, même lent.
pub fn schedule(flags: &[(bool, bool)]) -> Schedule {
    let pick = |keep: &dyn Fn(bool, bool) -> bool| {
        (0..flags.len())
            .filter(|&i| keep(flags[i].0, flags[i].1))
            .collect()
    };
    Schedule {
        serial: pick(&|_, serial| serial),
        beside: pick(&|slow, serial| slow && !serial),
        parallel: pick(&|slow, serial| !slow && !serial),
    }
}

/// Exécute `run` sur chaque élément de `items` selon `schedule` : ceux de
/// `schedule.serial` un par un, chacun seul, puis, en même temps, chacun de
/// ceux de `schedule.beside` dans sa propre tâche et ceux de
/// `schedule.parallel` répartis entre `jobs` tâches au plus. `report`
/// reçoit chaque résultat dans l'ordre des indices de `items` (pas dans
/// l'ordre de fin), dès que tous ceux qui le précèdent sont connus :
/// l'affichage est le même quel que soit `jobs`.
pub fn run_in_order<T: Sync, R: Send>(
    items: &[T],
    schedule: &Schedule,
    jobs: usize,
    run: &(dyn Fn(&T) -> R + Sync),
    report: &mut dyn FnMut(usize, R),
) {
    let (tx, rx) = mpsc::channel::<(usize, R)>();
    thread::scope(|scope| {
        scope.spawn(move || {
            for &index in &schedule.serial {
                let _ = tx.send((index, run(&items[index])));
            }
            let next = AtomicUsize::new(0);
            let workers = jobs.clamp(1, schedule.parallel.len().max(1));
            thread::scope(|pool| {
                for &index in &schedule.beside {
                    let tx = tx.clone();
                    pool.spawn(move || {
                        let _ = tx.send((index, run(&items[index])));
                    });
                }
                for _ in 0..workers {
                    let tx = tx.clone();
                    let next = &next;
                    pool.spawn(move || {
                        while let Some(&index) =
                            schedule.parallel.get(next.fetch_add(1, Ordering::Relaxed))
                        {
                            let _ = tx.send((index, run(&items[index])));
                        }
                    });
                }
            });
        });
        // Résultats remis dans l'ordre des indices, au fil de l'eau.
        let mut done: BTreeMap<usize, R> = BTreeMap::new();
        let mut reported = 0;
        for (index, result) in rx {
            done.insert(index, result);
            while let Some(result) = done.remove(&reported) {
                report(reported, result);
                reported += 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Assez de mémoire pour ne pas compter.
    const PLENTY: Option<u64> = Some(1 << 30);

    fn cores(n: usize) -> Option<NonZeroUsize> {
        NonZeroUsize::new(n)
    }

    #[test]
    fn twice_as_many_jobs_as_cores_run_scenarios_with_or_without_kvm() {
        // Mesuré sur 2 et 4 cœurs (`taskset`), avec et sans KVM, puis sur
        // 16 : voir la documentation de `default_jobs`.
        assert_eq!(default_jobs(cores(2), PLENTY, 384), 4);
        assert_eq!(default_jobs(cores(4), PLENTY, 384), 8);
        assert_eq!(default_jobs(cores(3), PLENTY, 384), 6);
        assert_eq!(default_jobs(cores(16), PLENTY, 384), 32);
    }

    #[test]
    fn there_is_always_at_least_one_job() {
        assert_eq!(default_jobs(cores(1), PLENTY, 384), 2);
        // Nombre de cœurs inconnu (`available_parallelism().ok()` vide,
        // tel que `host_default_jobs` le passe) : un scénario à la fois.
        assert_eq!(default_jobs(None, PLENTY, 384), 1);
        // Mémoire presque épuisée : une tâche quand même.
        assert_eq!(default_jobs(cores(16), Some(100), 384), 1);
        assert_eq!(default_jobs(cores(16), Some(0), 384), 1);
    }

    #[test]
    fn jobs_are_bounded_by_available_memory_and_a_measured_ceiling() {
        // Chaque machine virtuelle compte sa mémoire et ce que QEMU et
        // OVMF y ajoutent : 4 Gio disponibles, 384 Mio par machine.
        assert_eq!(default_jobs(cores(16), Some(4096), 384), 10);
        assert_eq!(default_jobs(cores(2), Some(4096), 384), 4);
        // Mémoire inconnue : les cœurs seuls.
        assert_eq!(default_jobs(cores(8), None, 384), 16);
        // Au-delà de MAX_DEFAULT_JOBS, rien de gagné (mesuré sur 16
        // cœurs).
        assert_eq!(default_jobs(cores(64), PLENTY, 384), MAX_DEFAULT_JOBS);
        assert_eq!(MAX_DEFAULT_JOBS, 32);
        assert_eq!(vm_footprint_mib(256), 384);
    }

    #[test]
    fn available_memory_is_read_from_proc_meminfo() {
        let meminfo = "MemTotal:       16314420 kB\nMemFree:         1062740 kB\n\
                       MemAvailable:   13275000 kB\nBuffers:          123 kB\n";
        assert_eq!(mem_available_mib(meminfo), Some(12963));
        assert_eq!(mem_available_mib("MemTotal: 1 kB\n"), None);
        assert_eq!(mem_available_mib("MemAvailable: x kB\n"), None);
        assert_eq!(mem_available_mib("MemAvailable: 2048 MB\n"), None);
        assert_eq!(mem_available_mib(""), None);
    }

    #[test]
    fn jobs_are_a_positive_number_of_tasks() {
        assert_eq!(parse_jobs("--jobs", "1"), Ok(1));
        assert_eq!(parse_jobs("BASALTE_TEST_JOBS", "12"), Ok(12));
        for bad in [
            "0",
            "",
            "-2",
            "1.5",
            " 4",
            "4 ",
            "x",
            "99999999999999999999999",
        ] {
            let err = parse_jobs("BASALTE_TEST_JOBS", bad).unwrap_err();
            assert!(
                err.contains("BASALTE_TEST_JOBS") && err.contains(&format!("« {bad} »")),
                "{bad} : {err}"
            );
        }
    }

    #[test]
    fn serial_scenarios_run_alone_first_and_slow_ones_run_beside() {
        // (lent, serial) dans l'ordre de la sélection.
        let flags = [
            (false, false),
            (false, true),
            (true, false),
            (false, false),
            (false, true),
        ];
        assert_eq!(
            schedule(&flags),
            Schedule {
                serial: vec![1, 4],
                beside: vec![2],
                parallel: vec![0, 3],
            }
        );
        assert_eq!(
            schedule(&[]),
            Schedule {
                serial: vec![],
                beside: vec![],
                parallel: vec![],
            }
        );
    }

    /// Attend, 10 s au plus, que `ready` soit vrai ; vrai s'il l'est
    /// devenu. Les tests ne dépendent ainsi pas de la charge de la
    /// machine : une tâche lente à démarrer est attendue, pas devancée.
    fn wait_until(ready: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !ready() {
            if start.elapsed() > Duration::from_secs(10) {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// Résultat d'une simulation.
    struct Simulation {
        /// Indices, dans l'ordre du compte rendu.
        reported: Vec<usize>,
        /// Indices, dans l'ordre de fin d'exécution.
        finished: Vec<usize>,
        /// Nombre maximal d'exécutions simultanées.
        peak: usize,
        /// Nombre d'exécutions en cours au début et à la fin de chaque
        /// scénario `serial`.
        during_serial: Vec<usize>,
    }

    /// Exécute des « scénarios » qui durent `ms[i]` millisecondes. Avant
    /// cela, chaque scénario qui n'est pas `serial` attend que `gather`
    /// exécutions aient été simultanées (rendez-vous : prouve qu'elles le
    /// peuvent) ; le scénario `last`, lui, attend que tous les autres
    /// aient fini.
    fn simulate(
        ms: &[u64],
        serial: &[bool],
        jobs: usize,
        gather: usize,
        last: Option<usize>,
    ) -> Simulation {
        let flags: Vec<(bool, bool)> = serial.iter().map(|&s| (false, s)).collect();
        let running = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let during_serial = Mutex::new(Vec::new());
        let finished = Mutex::new(Vec::new());
        let items: Vec<usize> = (0..ms.len()).collect();
        let run = |&i: &usize| {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            let gathered = if serial[i] {
                during_serial.lock().unwrap().push(now);
                true
            } else {
                wait_until(|| peak.load(Ordering::SeqCst) >= gather)
            };
            if last == Some(i) {
                assert!(wait_until(|| finished.lock().unwrap().len() == ms.len() - 1));
            }
            thread::sleep(Duration::from_millis(ms[i]));
            if serial[i] {
                // Toujours seul à la fin aussi.
                during_serial
                    .lock()
                    .unwrap()
                    .push(running.load(Ordering::SeqCst));
            }
            finished.lock().unwrap().push(i);
            running.fetch_sub(1, Ordering::SeqCst);
            (i * 10, gathered)
        };
        let mut reported = Vec::new();
        run_in_order(&items, &schedule(&flags), jobs, &run, &mut |i, r| {
            assert_eq!(r, (i * 10, true), "rendez-vous de {gather} manqué");
            reported.push(i);
        });
        Simulation {
            reported,
            finished: finished.into_inner().unwrap(),
            peak: peak.into_inner(),
            during_serial: during_serial.into_inner().unwrap(),
        }
    }

    #[test]
    fn results_are_reported_in_the_order_of_the_selection_whatever_ends_first() {
        // Le premier finit en dernier : rien n'est rapporté avant lui.
        let sim = simulate(&[0; 4], &[false; 4], 4, 4, Some(0));
        assert_eq!(sim.finished.last(), Some(&0));
        assert_eq!(sim.reported, [0, 1, 2, 3]);
        assert_eq!(sim.peak, 4);
    }

    #[test]
    fn no_more_than_jobs_scenarios_run_at_once() {
        // Rendez-vous à trois : les trois tâches tournent bien ensemble.
        let sim = simulate(&[20; 8], &[false; 8], 3, 3, None);
        assert_eq!(sim.reported, (0..8).collect::<Vec<_>>());
        assert_eq!(sim.peak, 3);
    }

    #[test]
    fn one_job_runs_one_scenario_at_a_time() {
        let start = Instant::now();
        let sim = simulate(&[40; 4], &[false; 4], 1, 1, None);
        assert_eq!(sim.reported, [0, 1, 2, 3]);
        assert_eq!(sim.peak, 1);
        assert!(start.elapsed() >= Duration::from_millis(160));
    }

    #[test]
    fn a_serial_scenario_never_shares_the_machine() {
        let serial = [false, true, false, false, true, false];
        // Les quatre autres se retrouvent ensemble, après les `serial`.
        let sim = simulate(&[20; 6], &serial, 6, 4, None);
        assert_eq!(sim.reported, (0..6).collect::<Vec<_>>());
        assert_eq!(sim.peak, 4);
        assert_eq!(sim.during_serial, [1, 1, 1, 1]);
    }

    #[test]
    fn slow_scenarios_run_beside_the_jobs_and_start_at_once() {
        // Un seul job : les rapides l'un après l'autre, le lent à côté,
        // lancé dès le début (rendez-vous à deux, avec le premier rapide).
        let items: Vec<usize> = (0..4).collect();
        let flags = [
            (false, false),
            (true, false),
            (false, false),
            (false, false),
        ];
        let running = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let fast_peak = AtomicUsize::new(0);
        let fast_running = AtomicUsize::new(0);
        let run = |&i: &usize| {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            let gathered = if flags[i].0 {
                wait_until(|| peak.load(Ordering::SeqCst) >= 2)
            } else {
                let fast = fast_running.fetch_add(1, Ordering::SeqCst) + 1;
                fast_peak.fetch_max(fast, Ordering::SeqCst);
                let ok = wait_until(|| peak.load(Ordering::SeqCst) >= 2);
                thread::sleep(Duration::from_millis(10));
                fast_running.fetch_sub(1, Ordering::SeqCst);
                ok
            };
            running.fetch_sub(1, Ordering::SeqCst);
            gathered
        };
        let mut reported = Vec::new();
        run_in_order(&items, &schedule(&flags), 1, &run, &mut |i, gathered| {
            assert!(gathered, "{i} : le lent n'a pas tourné à côté");
            reported.push(i);
        });
        assert_eq!(reported, [0, 1, 2, 3]);
        assert_eq!(peak.into_inner(), 2);
        assert_eq!(fast_peak.into_inner(), 1);
    }

    #[test]
    fn nothing_to_run_reports_nothing() {
        let sim = simulate(&[], &[], 8, 0, None);
        assert!(sim.reported.is_empty());
        assert_eq!(sim.peak, 0);
    }
}
