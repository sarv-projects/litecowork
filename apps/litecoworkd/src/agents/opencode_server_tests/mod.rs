use super::*;

fn test_server_config() -> OpenCodeServerConfig {
    #[cfg(windows)]
    {
        OpenCodeServerConfig::bounded(
            r"C:\Program Files\OpenCode\opencode.exe",
            r"C:\Users\LiteCowork\workspace",
        )
    }
    #[cfg(not(windows))]
    {
        OpenCodeServerConfig::bounded("/usr/bin/opencode", "/tmp/workspace")
    }
}

include!("part1.rs");
include!("part2.rs");
