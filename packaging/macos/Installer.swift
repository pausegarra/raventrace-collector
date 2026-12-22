import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.activate(ignoringOtherApps: true)

let spanish = Locale.preferredLanguages.first?.hasPrefix("es") == true
func tr(_ english: String, _ spanishText: String) -> String {
    spanish ? spanishText : english
}

let command = "raventrace-collector"
let installed = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent("Library/Application Support/RavenTrace/bin/" + command)
let exists = FileManager.default.isExecutableFile(atPath: installed.path)

func run(_ action: String) throws {
    let executable = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/" + command)
    let process = Process()
    process.executableURL = executable
    process.arguments = [action, "--quiet"]
    var environment = ProcessInfo.processInfo.environment
    if environment["SHELL"] == nil, let user = getpwuid(getuid()) {
        environment["SHELL"] = String(cString: user.pointee.pw_shell)
    }
    process.environment = environment
    let errors = Pipe()
    process.standardError = errors
    try process.run()
    let data = errors.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    if process.terminationStatus != 0 {
        let detail = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        throw NSError(domain: "dev.raventrace.installer", code: Int(process.terminationStatus),
                      userInfo: [NSLocalizedDescriptionKey: detail.isEmpty ? "Exit \(process.terminationStatus)" : detail])
    }
}

func install() {
    let prompt = NSAlert()
    prompt.messageText = exists ? tr("Update RavenTrace Collector", "Actualizar RavenTrace Collector")
                                : tr("Install RavenTrace Collector", "Instalar RavenTrace Collector")
    prompt.informativeText = exists ? tr(
        "Your settings, history and schedule will be preserved. If collection is paused, it will stay paused.",
        "Se conservarán tus ajustes, el historial y la programación. Si la recopilación está pausada, seguirá en pausa.") : tr(
        "Install for this user, add the command to your shell profile if needed and start collecting Codex usage at login and every five minutes by default. Sync is off by default. Existing settings and history are preserved.",
        "Se instalará para tu usuario y, si hace falta, se actualizará el perfil de tu terminal. Recopilará el consumo de Codex al iniciar sesión y cada cinco minutos por defecto. La sincronización viene desactivada. Se conservarán el historial y los ajustes existentes.")
    prompt.addButton(withTitle: exists ? tr("Update", "Actualizar") : tr("Install", "Instalar"))
    prompt.addButton(withTitle: tr("Cancel", "Cancelar")).keyEquivalent = "\u{1b}"
    if exists {
        prompt.addButton(withTitle: tr("Uninstall", "Desinstalar")).hasDestructiveAction = true
    }
    let choice = prompt.runModal()
    guard choice == .alertFirstButtonReturn || choice == .alertThirdButtonReturn else { return }
    let removing = choice == .alertThirdButtonReturn
    let result = NSAlert()
    do {
        try run(removing ? "uninstall" : "install")
        if removing {
            result.messageText = tr("RavenTrace Collector removed", "RavenTrace Collector desinstalado")
            result.informativeText = tr("Your history and settings were preserved.", "Se han conservado el historial y los ajustes.")
        } else {
            result.messageText = tr("RavenTrace Collector is installed", "RavenTrace Collector está instalado")
            result.informativeText = exists ? tr(
                "The update preserves the background schedule. Eject the disk image and check its status in Terminal.",
                "La actualización conserva la programación. Expulsa la imagen de disco y comprueba el estado en Terminal.") : tr(
                "Collection starts automatically. The first import can take a moment. Eject the disk image and open a new Terminal window to check the results.",
                "La recopilación empieza automáticamente. La primera importación puede tardar unos instantes. Expulsa la imagen de disco y abre una ventana nueva de Terminal para ver los resultados.")
            let field = NSTextField(labelWithString: command + " status")
            field.font = NSFont.monospacedSystemFont(ofSize: 13, weight: .medium)
            field.isSelectable = true
            field.sizeToFit()
            result.accessoryView = field
        }
    } catch {
        result.alertStyle = .warning
        result.messageText = tr("Could not complete the operation", "No se pudo completar la operación")
        result.informativeText = error.localizedDescription
    }
    result.addButton(withTitle: tr("Close", "Cerrar"))
    result.runModal()
}
install()
