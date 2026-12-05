# Apple Music TTML 歌词与网易云曲目评论
* artist= 歌手名
* album= 专辑名
* title= 曲目名
* duration= 时长
* songCount= 曲目数量
* code=atmos 歌词偏移
* headers= 翻译语言区域 ( 如: headers=cn )
* 翻译利用算法增加了逐字时间轴
* 当 Apple Music 歌词获取失败回退获取网易云歌词
* 需要 Apple Music 会员的 Media-User-Token 与网易云 MUSIC_U
## 安装
```text
cargo build --release
```
## 歌词 api
```text
/rest/ttml.view?title={title}&artist={artist}&album={album}&duration={duration}&code=atmos
```
## 专辑封面 api
```text
/rest/ttml.view/album/cover?album={album}&artist={artist}&duration={duration}&songCount={title}
```
## 歌手头像api
```text
/rest/ttml.view/artist/image?artist={artist}
```
## 歌手介绍api
```text
/rest/ttml.view/artist/info?artist={artist}
```
## 网易云评论小作文
```text
/rest/ttml.view/comment
```
## 区域语言列表
```text
https://gist.github.com/itouakirai/c8ba9df9dc65bd300094103b058731d0
```
<img width="2622" height="2196" alt="1" src="https://github.com/user-attachments/assets/55802848-8ed0-4a38-963f-1741fe6cf9e9" />

. 

<img width="2622" height="2196" alt="2" src="https://github.com/user-attachments/assets/3fec4725-09e1-400f-bca1-d071f65c08b6" />
