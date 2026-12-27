import Darwin
import Foundation
import SuflyorMLXCore

#if !arch(arm64)
#error("suflyor-mlx is an arm64-only sidecar")
#endif

@main
enum Main {
    static func main() async {
        do {
            guard CommandLine.arguments.count == 1 else { throw SidecarError.invalidStartup }
            let wire = try StartupConfiguration.readStartupLine(from: STDIN_FILENO)
            let startup = try StartupConfiguration(data: wire)
            try await SidecarServer(startup: startup).run()
        } catch {
            FileHandle.standardError.write(Data("suflyor-mlx failed\n".utf8))
            Darwin.exit(1)
        }
    }
}
