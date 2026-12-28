@preconcurrency import AVFoundation
import SwiftUI
import UIKit

/// Scans a `hitl://pair#...` QR code shown on the Mac (`hitl phone pair --qr`).
struct PairScanner: View {
    var onCode: (String) -> Void
    var onPaste: () -> Void
    var onClose: () -> Void

    @State private var permission: AVAuthorizationStatus = AVCaptureDevice.authorizationStatus(for: .video)
    @State private var hasCamera = AVCaptureDevice.default(for: .video) != nil

    var body: some View {
        ZStack {
            Ink.panel.ignoresSafeArea()
            if !hasCamera {
                fallback(
                    symbol: "camera.metering.unknown",
                    title: "Камера недоступна",
                    body: "Скопируй ссылку на Маке командой hitl phone pair --copy и вставь её из буфера обмена.",
                    settings: false
                )
            } else if permission == .authorized {
                QRPreview(onCode: onCode)
                    .ignoresSafeArea()
                overlay
            } else if permission == .notDetermined {
                VStack(spacing: 14) {
                    ProgressView().tint(Ink.soft)
                    Text("Запрашиваю доступ к камере…").font(.system(size: 15)).foregroundStyle(Ink.quiet)
                }
            } else {
                fallback(
                    symbol: "camera.fill",
                    title: "Нет доступа к камере",
                    body: "Разреши камеру в настройках iOS, отсканируй QR стандартной камерой iPhone или вставь ссылку из буфера.",
                    settings: true
                )
            }
        }
        .overlay(alignment: .topTrailing) {
            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 15, weight: .bold))
                    .foregroundStyle(Ink.text)
                    .frame(width: 40, height: 40)
                    .background(Circle().fill(Ink.bar.opacity(0.85)))
            }
            .padding(.top, 16)
            .padding(.trailing, 16)
            .accessibilityLabel("Закрыть")
        }
        .task {
            guard hasCamera, permission == .notDetermined else { return }
            let granted = await AVCaptureDevice.requestAccess(for: .video)
            permission = granted ? .authorized : .denied
        }
    }

    private var overlay: some View {
        VStack(spacing: 16) {
            Spacer()
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .stroke(Ink.text.opacity(0.9), lineWidth: 2.5)
                .frame(width: 240, height: 240)
                .background(Color.clear)
            Spacer()
            VStack(spacing: 10) {
                Text("Наведи на QR-код с Мака")
                    .font(.system(size: 18, weight: .semibold))
                    .foregroundStyle(Ink.text)
                Text("Запусти на Маке hitl phone pair --qr")
                    .font(.system(size: 14, design: .monospaced))
                    .foregroundStyle(Ink.who)
                Button(action: onPaste) {
                    Text("Вставить ссылку из буфера")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(Ink.linked)
                        .padding(.top, 4)
                }
            }
            .padding(.horizontal, 22)
            .padding(.vertical, 16)
            .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(Ink.bar.opacity(0.88)))
            .padding(.bottom, 32)
        }
    }

    private func fallback(symbol: String, title: String, body: String, settings: Bool) -> some View {
        VStack(spacing: 14) {
            Image(systemName: symbol).font(.system(size: 42, weight: .light)).foregroundStyle(Ink.faint)
            Text(title).font(.system(size: 20, weight: .semibold)).foregroundStyle(Ink.text)
            Text(body).font(.system(size: 15)).foregroundStyle(Ink.quiet).multilineTextAlignment(.center)
            VStack(spacing: 10) {
                if settings {
                    Button {
                        if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
                    } label: {
                        Text("Открыть настройки")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(Ink.bar)
                            .frame(maxWidth: .infinity, minHeight: 46)
                            .background(RoundedRectangle(cornerRadius: 13, style: .continuous).fill(Ink.text))
                    }
                }
                Button(action: onPaste) {
                    Text("Вставить ссылку с Мака")
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(Ink.text)
                        .frame(maxWidth: .infinity, minHeight: 46)
                        .background(RoundedRectangle(cornerRadius: 13, style: .continuous).fill(Ink.key))
                }
            }
            .padding(.top, 8)
        }
        .padding(28)
    }
}

private struct QRPreview: UIViewControllerRepresentable {
    var onCode: (String) -> Void

    func makeUIViewController(context: Context) -> QRScannerController {
        QRScannerController(onCode: onCode)
    }

    func updateUIViewController(_ controller: QRScannerController, context: Context) {
        controller.onCode = onCode
    }
}

private final class QRScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: (String) -> Void
    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "dev.nextster.hitl.qr")
    private var preview: AVCaptureVideoPreviewLayer?
    private var delivered = false

    init(onCode: @escaping (String) -> Void) {
        self.onCode = onCode
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Use init(onCode:)") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        let preview = AVCaptureVideoPreviewLayer(session: session)
        preview.videoGravity = .resizeAspectFill
        preview.frame = view.bounds
        view.layer.addSublayer(preview)
        self.preview = preview

        let session = self.session
        queue.async { [weak self] in
            guard let self,
                  let camera = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: camera),
                  session.canAddInput(input)
            else { return }
            session.beginConfiguration()
            session.addInput(input)
            let output = AVCaptureMetadataOutput()
            if session.canAddOutput(output) {
                session.addOutput(output)
                output.setMetadataObjectsDelegate(self, queue: .main)
                if output.availableMetadataObjectTypes.contains(.qr) {
                    output.metadataObjectTypes = [.qr]
                }
            }
            session.commitConfiguration()
            session.startRunning()
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        let session = self.session
        queue.async {
            if session.isRunning { session.stopRunning() }
        }
    }

    nonisolated func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject],
                                    from connection: AVCaptureConnection) {
        guard let value = metadataObjects.compactMap({ ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }).first,
              !value.isEmpty
        else { return }
        Task { @MainActor [weak self] in
            guard let self, !self.delivered else { return }
            self.delivered = true
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            let session = self.session
            self.queue.async {
                if session.isRunning { session.stopRunning() }
            }
            self.onCode(value)
        }
    }
}
