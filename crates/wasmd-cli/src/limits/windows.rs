use firehazard::job::object::{
    BasicLimitInformation, CpuRateControlInformation, ExtendedLimitInformation, GroupAffinity,
    limit,
};
use firehazard::{
    assign_process_to_job_object, create_job_object_w, get_current_process,
    query_information_job_object, set_information_job_object,
};

use super::Limits;
use crate::CliError;

pub(super) fn apply(limits: &Limits) -> Result<(), CliError> {
    // Configure an empty, anonymous job first. Joining a job is irreversible.
    let job = create_job_object_w(None, ()).map_err(job_error("create a resource limit job"))?;
    if let Some(millis) = limits.cpu_millis {
        // Count logical processors across all groups before joining any parent job.
        let groups: Vec<GroupAffinity> = query_information_job_object(&job)
            .map_err(job_error("query processor groups for cpus"))?;
        let processors = groups.iter().map(|group| group.mask.count_ones()).sum();
        let cpu = cpu_limit(millis, processors)?;
        set_information_job_object(&job, cpu).map_err(job_error("set cpus"))?;
    }
    if let Some(bytes) = limits.memory_bytes {
        let memory = memory_limit(bytes)?;
        set_information_job_object(&job, memory).map_err(job_error("set mem_limit"))?;
    }
    // Without KILL_ON_JOB_CLOSE the job survives closing this handle until
    // the service and all its descendants exit.
    assign_process_to_job_object(&job, get_current_process())
        .map_err(job_error("apply resource limits to the service process"))
}

fn job_error(action: &'static str) -> impl FnOnce(firehazard::Error) -> CliError {
    move |error| {
        CliError::input(format!(
            "cannot {action} on Windows: {}",
            std::io::Error::from(error)
        ))
    }
}

fn cpu_limit(millis: u32, processors: u32) -> Result<CpuRateControlInformation, CliError> {
    if processors == 0 {
        return Err(CliError::input("cannot determine Windows CPU capacity"));
    }
    if u64::from(millis) > u64::from(processors) * 1_000 {
        return Err(CliError::input(format!(
            "cpus exceeds Windows host capacity ({processors} logical processors)"
        )));
    }
    // Windows uses 10,000 units for the entire host. Round down so the cap
    // never grants more CPU time than requested.
    let rate = u64::from(millis) * 10 / u64::from(processors);
    if rate == 0 {
        return Err(CliError::input(
            "cpus is below the Windows minimum of 0.01% of host CPU capacity",
        ));
    }
    let rate = u32::try_from(rate).expect("CPU rate is at most 10,000");
    Ok(CpuRateControlInformation::from_cpu_rate(rate, true, false))
}

fn memory_limit(bytes: u64) -> Result<ExtendedLimitInformation, CliError> {
    let bytes = usize::try_from(bytes)
        .map_err(|_| CliError::input("mem_limit exceeds the Windows process address range"))?;
    if bytes == 0 {
        return Err(CliError::input("mem_limit must be positive"));
    }
    Ok(ExtendedLimitInformation {
        basic_limit_information: BasicLimitInformation {
            limit_flags: limit::PROCESS_MEMORY | limit::JOB_MEMORY,
            ..BasicLimitInformation::default()
        },
        process_memory_limit: bytes,
        job_memory_limit: bytes,
        ..ExtendedLimitInformation::default()
    })
}

#[cfg(test)]
mod tests {
    use super::{cpu_limit, limit, memory_limit};

    #[test]
    fn cpu_caps_are_fractions_of_all_logical_processors() {
        for (millis, processors, rate) in [
            (1_000, 8, 1_250),
            (500, 8, 625),
            (1_500, 4, 3_750),
            (1_000, 3, 3_333),
            (12_000, 12, 10_000),
            (2, 16, 1),
        ] {
            let cpu = cpu_limit(millis, processors).unwrap();
            assert!(cpu.is_enabled() && cpu.is_hard_cap());
            assert_eq!(cpu.cpu_rate(), Some(rate));
        }
    }

    #[test]
    fn rejects_unrepresentable_cpu_caps() {
        for (millis, processors) in [(1_000, 0), (0, 1), (1, 16), (16_001, 16), (u32::MAX, 8)] {
            assert!(cpu_limit(millis, processors).is_err());
        }
    }

    #[test]
    fn limits_committed_memory_in_bytes_for_the_process_and_job() {
        let bytes = 256 * 1024 * 1024;
        let memory = memory_limit(bytes).unwrap();
        assert_eq!(
            memory.basic_limit_information.limit_flags,
            limit::PROCESS_MEMORY | limit::JOB_MEMORY
        );
        assert_eq!(memory.process_memory_limit, 268_435_456);
        assert_eq!(memory.job_memory_limit, 268_435_456);
        assert!(memory_limit(0).is_err());
        #[cfg(target_pointer_width = "32")]
        assert!(memory_limit(u64::from(u32::MAX) + 1).is_err());
    }
}
