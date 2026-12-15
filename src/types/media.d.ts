declare namespace IMedia {
  export type SupportMediaItem = {
    music: IMusic.IMusicItem;
    album: IAlbum.IAlbumItem;
    artist: IArtist.IArtistItem;
    sheet: IMusic.IMusicSheetItem;
    lyric: ILyric.ILyricItem;
  };

  export type SupportMediaType = keyof SupportMediaItem;

  interface IUnique {
    /** 唯一id */
    id: string | number;
    $?: any;
    [k: string | number | symbol]: any;
  }

  /** 基础媒体类型 */
  interface IMediaBase extends IUnique {
    /** 媒体来源平台，如本地等 */
    platform: string;
    /** 收藏入口类型，用于恢复到正确的详情页。 */
    $$favoriteType?: "sheet" | "album" | "toplist";
    [k: string | number | symbol]: any;
  }
}

declare namespace IMusic {
  type IMusicSheetSortType =
    | "None"
    | "title"
    | "artist"
    | "album"
    | "time"
    | "time-rev";

  interface IMusicSource {
    audioInfo?: {
      codec?: string;
      channels?: number;
      decoder?: string;
      outputVerified?: boolean;
    };
    /** 播放的http请求头 */
    headers?: Record<string, string>;
    /** 兜底播放 */
    url?: string;
    /** UA */
    userAgent?: string;
  }

  interface IMusicItem extends IMedia.IMediaBase {
    /** 作者 */
    artist: string;
    /** 歌曲标题 */
    title: string;
    /** 时长(s) */
    duration?: number;
    /** 专辑名 */
    album?: string;
    /** 专辑封面图 */
    artwork?: string;
    /** 默认音源 */
    url?: string;
    /** MV 标识；网易云等平台通常直接返回数字 ID。 */
    mv?: string | number;
    /** 视频媒体标识（汽水等视频型插件使用）。 */
    videoId?: string | number;
    /** 视频媒体条目标记。 */
    is_video?: boolean;
    /** 视频分辨率/档位。 */
    videoQuality?: string;
    // todo: 格式化
    /** 歌词URL */
    lrc?: string;
    /** 歌词文本 */
    rawLrc?: string;
    // 其他
    [k: string | number | symbol]: any;
  }

  // 音乐的内部数据
  interface IMusicItemInternalData {
    downloadData?: {
      path: string;
      quality: IQualityKey;
      completedAt?: number;
    };
  }

  interface IImportedSheetSource {
    pluginHash: string;
    platform: string;
    input: string;
  }

  interface ISheetTrackOwnership {
    platform: string;
    id: string | number;
    manual: boolean;
    sourceKeys: string[];
  }

  interface IMusicSheetItem extends IMedia.IMediaBase {
    /** 封面图 */
    artwork?: string;
    /** 标题 */
    title: string;
    /** 描述 */
    description?: string;
    /** 作品总数 */
    worksNum?: number;
    /** 播放次数 */
    playCount?: number;
    /** 播放列表 */
    musicList?: IMusicItem[];
    /** 是否为导入接口返回的完整歌单快照 */
    isImported?: boolean;
    /** 导入来源；本地歌单可合并多个导入歌单。 */
    importSources?: IImportedSheetSource[];
    /** 收藏快照/备份中的归属；本地数据库按歌曲关系持久化。 */
    importOwnership?: ISheetTrackOwnership[];
    /** 歌单创建日期 */
    createAt?: number;
    /** 歌单内歌曲排序方式 */
    sortType?: IMusicSheetSortType;
    // 歌单作者
    artist?: string;
  }

  /** 数据库中存储的歌单列表，其中音乐列表只存id */
  interface IDBMusicSheetItem extends IMusicSheetItem {
    musicList?: IMedia.IMediaBase[];
  }

  interface ILocalMusicList {
    folder: string;
    musicList: IMusic.IMusicItem[];
  }

  /** 歌单集合 */
  export interface IMusicSheetGroupItem {
    title?: string;
    data: Array<IMusicSheetItem>;
  }

  // 音质
  export type IQualityKey = "96k" | "128k" | "192k" | "320k" | "flac" | "flac24bit" | "hires" | "vinyl" | "dolby" | "atmos" | "atmos_plus" | "atmos_pro" | "master";

  /** 音质信息 */
  export type IQuality = Partial<Record<IQualityKey, { url?: string; size?: string | number }>>;

  type IMusicItemPartial = Partial<IMusicItem>;
}

declare namespace IAlbum {
  interface IAlbumItem extends IMusic.IMusicSheetItem {
    artwork?: string;
    title: string;
    date?: string;
    artist?: string;
    description: string;
    /** 专辑内有多少作品 */
    worksNum?: number;
    musicList?: IMusic.IMusicItem[];
  }
}

declare namespace IArtist {
  interface IArtistItem {
    name: string;
    id: string | number;
    fans?: number;
    description?: string;
    platform: string;
    avatar: string;
    musicList?: IMusic.IMusicItem[];
    albumList?: IAlbum.IAlbumItem[];
  }

  type ArtistMediaType = "music" | "album";
}

declare namespace ILyric {
  type LyricFormat =
    | "ttml"
    | "lrc"
    | "lrc-a2"
    | "yrc"
    | "qrc"
    | "eslrc"
    | "lyl"
    | "lys"
    | "lqe"
    | "plain";

  interface ILyricItem extends IMusic.IMusicItem {
    /** 歌词（无时间戳） */
    rawLrcTxt?: string;
  }

  interface ILyricSource {
    lrc?: string;
    rawLrc?: string;
    /** 原始歌词格式；本地侧车文件会根据扩展名提供 */
    format?: LyricFormat;
    translation?: string;
    romanization?: string;
  }

  interface IRubyWordData {
    text: string;
    startTime: number;
    endTime: number;
  }

  /** 逐字时间轴数据 */
  interface IWordData {
    /** 文本片段 */
    text: string;
    /** 开始时间（秒） */
    startTime: number;
    /** 持续时长（秒） */
    duration: number;
    /** 结束时间（秒） */
    endTime: number;
    /** 行内索引 */
    index: number;
    /** 是否为空白片段 */
    space?: boolean;
    /** 是否为伪逐字（均分生成） */
    isVirtual?: boolean;
    /** TTML 逐字音译 */
    romanWord?: string;
    /** TTML Ruby 注音 */
    ruby?: IRubyWordData[];
    /** TTML 不雅词标记 */
    obscene?: boolean;
  }
}

declare namespace IComment {
  interface ICommentItem {
    id?: string | number;
    // 用户名
    nickName: string;
    // 头像
    avatar?: string;
    // 评论内容
    comment: string;
    // 点赞数
    like?: number;
    // 评论时间
    createAt?: number;
    // 地址
    location?: string;
  }

  interface IComment extends ICommentItem {
    // 回复
    replies?: IComment[];
  }
}
