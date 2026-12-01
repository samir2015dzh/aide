import SwiftUI

/// Logging this phone in to the owner's server (as the Android app's onboarding): its address, the account and the
/// password; a new server's setup code too, the first time. The server signs for this phone at once.
struct LoginView: View {
    @EnvironmentObject var model: AppModel
    @State private var server = ""
    @State private var account = ""
    @State private var password = ""
    @State private var setupCode = ""
    @State private var newServer = false
    @State private var busy = false
    @State private var failure: String?

    private var ready: Bool {
        !server.trimmingCharacters(in: .whitespaces).isEmpty && !account.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
            && (!newServer || !setupCode.trimmingCharacters(in: .whitespaces).isEmpty)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField(t("Server address, e.g. https://aide.example.com", "服务器地址，例如 https://aide.example.com"), text: $server)
                        .keyboardType(.URL).textContentType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField(t("Account", "账号"), text: $account)
                        .textContentType(.username).textInputAutocapitalization(.never).autocorrectionDisabled()
                    SecureField(t("Password", "密码"), text: $password).textContentType(.password)
                } footer: {
                    Text(t("The account and password you set on your Aide server.", "你在自己的 Aide 服务器上设的账号和密码。"))
                }
                Section {
                    Toggle(t("A new server (first time)", "新服务器（第一次用）"), isOn: $newServer)
                    if newServer {
                        TextField(t("Setup code the server printed", "服务器启动时打印的设置码"), text: $setupCode)
                            .textInputAutocapitalization(.never).autocorrectionDisabled()
                    }
                }
                if let failure {
                    Section { Label(failure, systemImage: "exclamationmark.circle").foregroundStyle(Fluent.danger) }
                }
                Section {
                    Button {
                        Task {
                            busy = true
                            failure = await model.logIn(server: server.trimmingCharacters(in: .whitespaces), account: account.trimmingCharacters(in: .whitespaces),
                                                        password: password, setupCode: newServer ? setupCode.trimmingCharacters(in: .whitespaces) : "")
                            busy = false
                        }
                    } label: {
                        HStack {
                            Spacer()
                            if busy { ProgressView() } else { Text(t("Log In", "登录")).bold() }
                            Spacer()
                        }
                    }
                    .disabled(!ready || busy)
                }
            }
            .navigationTitle(t("Log in to Aide", "登录 Aide"))
        }
    }
}
