export type ConnStatus =
  | "idle"
  | "connecting"
  | "waiting"
  | "live"
  | "reconnecting"
  | "offline"
  | "error";

export interface RoomOwner {
  userId: string;
  uniqueId: string;
  nickname: string;
  profilePictureUrl: string;
  followerCount: number;
}

export interface RoomStatus {
  roomId: string;
  isLive: boolean;
  title: string;
  viewerCount: number;
  owner: RoomOwner;
  streamStartedAt?: number;
  coverUrl?: string;
  hlsUrl?: string;
}

export interface ConnectionState {
  status: ConnStatus;
  username: string;
  room: RoomStatus | null;
  error: string | null;
}

export interface EngineStatus {
  kind: "onnx" | "mock" | "edge";
  model: string;
  sampleRate: number;
  voices: string[];
  threads: number;
}

export type LikeAlertMode = "milestones" | "every";

export interface TtsSettings {
  language: string;
  voice: string;
  speed: number;
  volume: number;
  template: string;
  blacklist: string[];
  maxLen: number;
  cooldownSecs: number;
  transliterate: boolean;
  readGifts: boolean;
  giftTemplate: string;
  minGiftDiamonds: number;
  chatOnlyFollowers: boolean;
  chatOnlySubscribers: boolean;
  likeAlertsEnabled: boolean;
  likeAlertMode: LikeAlertMode;
  likeMilestones: number[];
  likeEveryStep: number;
  likeAlertTemplate: string;
}

export interface QueueItem {
  id: number;
  user: string;
  uniqueId: string;
  text: string;
  raw: string;
  language: string;
  priority: "high" | "normal";
  kind: string;
  voice: string;
  speed: number;
  createdAt: number;
}

export interface QueueSnapshot {
  active: QueueItem | null;
  items: QueueItem[];
  dropped: number;
  capacity: number;
}

export interface AppConfig {
  queueCapacity: number;
  autoConnect: boolean;
  serverPort: number;
  lanEnabled?: boolean;
  lanUrl?: string;
}

export interface Stats {
  received: number;
  spoken: number;
  filtered: number;
  dropped: number;
}

export interface ModelDto {
  id: string;
  name: string;
  description: string;
  approxSizeMb: number;
  installed: boolean;
  active: boolean;
  diskSizeBytes?: number;
}

export interface ModelProgressEvent {
  modelId: string;
  status: "downloading" | "verifying" | "complete" | "error";
  percent: number;
  downloadedBytes: number;
  totalBytes: number;
  currentFile: string;
  message?: string;
}

export interface AppStateDto {
  connection: ConnectionState;
  engine: EngineStatus;
  edgeEngine: EngineStatus;
  settings: TtsSettings;
  config: AppConfig;
  queue: QueueSnapshot;
  paused: boolean;
  stats: Stats;
  serverMode: boolean;
  nativeAudio?: boolean;
  engineNote: string | null;
  dataDir: string;
  models: ModelDto[];
}

export interface ActivityEvent {
  id: number;
  kind: string;
  user: string;
  text: string;
  status: "queued" | "filtered" | "dropped" | "seen";
  reason: string | null;
}

export type ServerEvent =
  | { type: "state"; state: AppStateDto }
  | {
      type: "utterance";
      seq: number;
      item: QueueItem;
      wav: string;
      durationMs: number;
    }
  | ({ type: "activity" } & ActivityEvent)
  | { type: "log"; level: string; message: string }
  | ({ type: "modelProgress" } & ModelProgressEvent);
