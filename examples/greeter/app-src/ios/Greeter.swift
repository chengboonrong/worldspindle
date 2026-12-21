import CoreLocation
import SwiftUI

/// Test fixture: type a name, press Greet, read the greeting; press Locate to
/// ask for location.
@main
struct GreeterApp: App {
    var body: some Scene {
        WindowGroup { ContentView() }
    }
}

struct ContentView: View {
    @State private var name = ""
    @State private var greeting = ""
    @State private var notes = ""
    @State private var city = ""
    @StateObject private var locator = Locator()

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
                Button("Locate") { locator.ask() }
                    .accessibilityIdentifier("locate")
                Text(locator.status)
                    .accessibilityIdentifier("location")
                TextEditor(text: $notes)
                    .frame(height: 88)
                    .border(Color.secondary)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                    .accessibilityIdentifier("notes")
                ForEach(1...40, id: \.self) { i in
                    Text("Row \(i)")
                        .accessibilityIdentifier("row-\(i)")
                    if i == 8 {
                        TextField("City", text: $city)
                            .textFieldStyle(.roundedBorder)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            .accessibilityIdentifier("city")
                        Text(city.isEmpty ? "" : "From \(city)")
                            .accessibilityIdentifier("from")
                    }
                }
            }
            .padding(32)
        }
    }
}

/// Asks only while undecided, as an app should. The status changes once the
/// user, or a pre-granted permission, has decided.
final class Locator: NSObject, ObservableObject, CLLocationManagerDelegate {
    private let manager = CLLocationManager()
    private var asked = false
    @Published var status = "Location not asked"

    override init() {
        super.init()
        manager.delegate = self
    }

    func ask() {
        asked = true
        if manager.authorizationStatus == .notDetermined {
            manager.requestWhenInUseAuthorization()
        } else {
            update()
        }
    }

    func locationManagerDidChangeAuthorization(_: CLLocationManager) {
        if asked { update() }
    }

    private func update() {
        switch manager.authorizationStatus {
        case .authorizedWhenInUse, .authorizedAlways: status = "Location allowed"
        case .notDetermined: status = "Location not asked"
        default: status = "Location denied"
        }
    }
}
