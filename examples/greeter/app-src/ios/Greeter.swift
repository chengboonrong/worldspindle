import SwiftUI

/// Test fixture: type a name, press Greet, read the greeting.
@main
struct GreeterApp: App {
    var body: some Scene {
        WindowGroup { ContentView() }
    }
}

struct ContentView: View {
    @State private var name = ""
    @State private var greeting = ""

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                TextField("Name", text: $name)
                    .textFieldStyle(.roundedBorder)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                    .accessibilityIdentifier("name")
                Button("Greet") { greeting = "Hello, \(name)" }
                    .accessibilityIdentifier("greet")
                Text(greeting)
                    .font(.title)
                    .accessibilityIdentifier("greeting")
                ForEach(1...40, id: \.self) { i in
                    Text("Row \(i)")
                        .accessibilityIdentifier("row-\(i)")
                }
            }
            .padding(32)
        }
    }
}
