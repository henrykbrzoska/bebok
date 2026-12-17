/**
 * QR pairing scanner: point the camera at the engine QR (shown by the desktop
 * Start view) or paste the address by hand, then adopt it as a fixed profile.
 *
 * Scanning uses the W3C Shape Detection `BarcodeDetector` (Chromium / Android
 * WebView). Where it or `getUserMedia` is missing, or the camera is denied,
 * the manual address field stays available as the fallback.
 */

import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  OnDestroy,
  inject,
  output,
  signal,
  viewChild,
} from '@angular/core';
import { FormsModule } from '@angular/forms';

import { EngineClient } from '../../core/engine-client.service';
import { EventsStore } from '../../core/events.store';
import { parsePairingPayload } from '../../core/transport.strategy';
import { I18nService } from '../../i18n/i18n.service';

/** The slice of the Shape Detection API used here. */
interface BarcodeDetectorLike {
  detect(source: CanvasImageSource): Promise<Array<{ rawValue: string }>>;
}
type BarcodeDetectorCtor = new (options: { formats: string[] }) => BarcodeDetectorLike;

@Component({
  selector: 'app-qr-scanner',
  imports: [FormsModule],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div class="qr-scanner" data-testid="qr-scanner">
      <h3 class="micro-label">{{ t('qr.scanTitle') }}</h3>
      <p class="card-hint">{{ t('qr.scanHint') }}</p>

      <div class="actions">
        @if (!scanning()) {
          <button
            type="button"
            class="primary"
            data-testid="qr-scan-btn"
            [disabled]="busy()"
            (click)="startScan()"
          >
            {{ t('qr.scanButton') }}
          </button>
        } @else {
          <button type="button" data-testid="qr-stop-btn" (click)="stopScan()">
            {{ t('qr.stop') }}
          </button>
        }
      </div>

      <video
        #video
        class="qr-video"
        data-testid="qr-video"
        playsinline
        muted
        [hidden]="!scanning()"
      ></video>
      @if (scanning()) {
        <p class="card-hint" data-testid="qr-scanning">{{ t('qr.scanning') }}</p>
      }
      @if (cameraError(); as message) {
        <p class="card-hint" data-testid="qr-camera-error">{{ message }}</p>
      }

      <label class="field">
        <span class="field-label">{{ t('qr.manualLabel') }}</span>
        <input
          type="text"
          class="mono-input"
          data-testid="qr-manual-input"
          [ngModel]="manual()"
          (ngModelChange)="manual.set($event)"
          placeholder="http://192.168.1.10:8787/?token=…"
          spellcheck="false"
          autocapitalize="off"
          autocorrect="off"
        />
      </label>
      <div class="actions">
        <button
          type="button"
          class="primary"
          data-testid="qr-manual-connect"
          [disabled]="busy() || !manual().trim()"
          (click)="connectManual()"
        >
          {{ busy() ? t('start.connecting') : t('qr.manualConnect') }}
        </button>
      </div>

      @if (error()) {
        <div class="error-banner" data-testid="qr-error">{{ error() }}</div>
      }
    </div>
  `,
  styles: `
    .qr-scanner {
      display: flex;
      flex-direction: column;
      gap: var(--space-8);
      margin-top: var(--space-12);
    }
    .qr-video {
      width: 100%;
      max-width: 320px;
      border-radius: var(--radius-control);
      background: #000;
    }
  `,
})
export class QrScanner implements OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly i18n = inject(I18nService);

  readonly t = this.i18n.t.bind(this.i18n);

  /** Emitted after the engine was adopted and the profile saved. */
  readonly paired = output<void>();

  private readonly video = viewChild<ElementRef<HTMLVideoElement>>('video');

  readonly scanning = signal(false);
  readonly busy = signal(false);
  readonly cameraError = signal<string | null>(null);
  readonly error = signal<string | null>(null);
  readonly manual = signal('');

  private stream: MediaStream | null = null;
  private detector: BarcodeDetectorLike | null = null;
  private frame: number | null = null;

  /** Open the camera and decode QR codes until one pairs (or the user stops). */
  async startScan(): Promise<void> {
    this.error.set(null);
    this.cameraError.set(null);
    const Ctor = (globalThis as { BarcodeDetector?: BarcodeDetectorCtor }).BarcodeDetector;
    if (!Ctor || !navigator.mediaDevices?.getUserMedia) {
      this.cameraError.set(this.t('qr.cameraUnsupported'));
      return;
    }
    try {
      this.detector = new Ctor({ formats: ['qr_code'] });
      this.stream = await navigator.mediaDevices.getUserMedia({
        video: { facingMode: 'environment' },
        audio: false,
      });
    } catch {
      this.cameraError.set(this.t('qr.cameraDenied'));
      this.releaseStream();
      return;
    }
    const video = this.video()?.nativeElement;
    if (!video) {
      this.stopScan();
      return;
    }
    video.srcObject = this.stream;
    await video.play().catch(() => undefined);
    this.scanning.set(true);
    this.queueFrame();
  }

  stopScan(): void {
    if (this.frame !== null) {
      cancelAnimationFrame(this.frame);
      this.frame = null;
    }
    this.releaseStream();
    this.scanning.set(false);
  }

  connectManual(): void {
    void this.pair(this.manual());
  }

  ngOnDestroy(): void {
    this.stopScan();
  }

  private queueFrame(): void {
    this.frame = requestAnimationFrame(() => {
      this.frame = null;
      void this.scanFrame();
    });
  }

  private async scanFrame(): Promise<void> {
    const video = this.video()?.nativeElement;
    if (!this.scanning() || !video || !this.detector || this.busy()) {
      return;
    }
    if (video.readyState >= 2) {
      try {
        const codes = await this.detector.detect(video);
        const value = codes[0]?.rawValue;
        if (value) {
          // Pairing stops the camera; a failure also stops it so one QR code
          // is not probed again and again. The user restarts the scan.
          await this.pair(value);
          return;
        }
      } catch {
        /* a single undecodable frame is not an error */
      }
    }
    if (this.scanning()) {
      this.queueFrame();
    }
  }

  /**
   * Adopt an engine address (scanned or typed): probe it through `reconnect`,
   * and only after it answers persist it as the fixed profile.
   */
  private async pair(raw: string): Promise<boolean> {
    const url = parsePairingPayload(raw);
    if (!url) {
      this.error.set(this.t('qr.invalid'));
      return false;
    }
    this.busy.set(true);
    this.error.set(null);
    this.stopScan();
    try {
      await this.engine.reconnect(url);
      this.engine.saveFixedProfile(url);
      this.events.restart();
      this.paired.emit();
      return true;
    } catch (err) {
      this.error.set(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      this.busy.set(false);
    }
  }

  private releaseStream(): void {
    this.stream?.getTracks().forEach((track) => track.stop());
    this.stream = null;
    const video = this.video()?.nativeElement;
    if (video) {
      video.srcObject = null;
    }
  }
}
