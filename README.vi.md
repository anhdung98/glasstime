# Glasstime

Đồng hồ sống động ngay trên hình nền máy tính. Đồng hồ nằm sau các biểu tượng, đè lên đúng hình nền
bạn đang dùng, và khúc xạ hình nền đó qua lớp kính lỏng theo thời gian thực.

[English](README.md)

![Chữ số Liquid Glass biến hình trên nền động](docs/liquid-glass.webp)

## Tính năng

- **13 kiểu đồng hồ**: Liquid Glass, Thẻ kính, Tối giản, Lật số, Neon, Cực quang, Nước dâng (đầy dần
  sau mỗi phút), Ma trận điểm, LED 7 đoạn, Sóng vọng, Kim, Kim kính và Vòng tròn.
- **Độ chi tiết tuỳ chọn**: chỉ giờ phút, có giây, hoặc thêm 1, 2, 3 chữ số phần lẻ của giây.
- **Kích thước và vị trí tuỳ ý**: kéo đồng hồ trong khung xem trước, cuộn để đổi kích thước, hoặc
  căn nhanh vào góc. Giây và mili giây có cỡ riêng. Một dòng hoặc xếp chồng, 12 hoặc 24 giờ.
- **Giữ nguyên hình nền của bạn**: mặc định đồng hồ nằm trên hình nền hiện tại và tự cập nhật khi
  hình đổi, kể cả Windows Spotlight và ứng dụng Bing Wallpaper.
- **Hoặc chọn nền khác**: ảnh Bing mỗi ngày, Windows Spotlight (dùng được cả trên Mac), ảnh của bạn,
  trình chiếu thư mục, 4 hiệu ứng nền động hoặc màu trơn. Có thể làm tối, làm mờ, giảm màu hoặc cho
  ảnh trôi chậm.
- **Tự phối màu**: chữ tự chuyển tối trên ảnh sáng, màu nhấn lấy từ chính bức ảnh.
- **Nhẹ máy**: chỉ vẽ khi có chuyển động và tạm dừng khi có cửa sổ toàn màn hình che desktop.

![Các kiểu đồng hồ](docs/styles.webp)

## Cài đặt

Bản dựng cho Windows 10/11 (x64) và macOS 11 trở lên có ở
[trang phát hành](https://github.com/anhdung98/glasstime/releases) sau khi gắn phiên bản. Mỗi commit
cũng được [CI](https://github.com/anhdung98/glasstime/actions/workflows/ci.yml) dựng sẵn: mở một lần
chạy và tải artifact (cần tài khoản GitHub).

Ứng dụng chưa được ký bằng chứng chỉ trả phí, nên lần đầu mở Windows SmartScreen sẽ hỏi xác nhận,
còn macOS cần bạn cho phép trong Cài đặt hệ thống → Quyền riêng tư & Bảo mật.

Tự dựng bằng [Rust](https://rustup.rs) 1.92 trở lên:

```
git clone https://github.com/anhdung98/glasstime
cd glasstime
cargo run --release
```

## Sử dụng

Cửa sổ cài đặt tự mở ở lần chạy đầu. Sau đó hãy bấm biểu tượng đồng hồ ở khay hệ thống (hoặc thanh
menu trên Mac), hay mở lại ứng dụng. Đóng cửa sổ cài đặt thì đồng hồ vẫn chạy.

## Cần biết

- **macOS không cho ứng dụng đọc một số hình nền**, như Aerial và hình nền động. Khi đó đồng hồ được
  vẽ trong suốt đè lên trên. Đa số kiểu vẫn đẹp, nhưng kính không có gì để khúc xạ; hãy chọn nguồn
  nền khác để thấy trọn hiệu ứng.
- **Trên Windows, ảnh luôn hiển thị kiểu "Fill"**, dù bạn chọn kiểu nào trong Windows.
- **Chỉ dùng mạng khi bạn chọn Bing hoặc Spotlight**, khoảng mỗi giờ một lần. Hai nguồn này không phải
  API công khai chính thức nên có thể thay đổi. Ảnh thuộc về chủ sở hữu và chỉ được lưu tạm.

## Giấy phép

[MIT](LICENSE). Các phông chữ đi kèm theo giấy phép SIL Open Font License, xem `assets/fonts`.
Glasstime không liên kết với Apple hay Microsoft.
