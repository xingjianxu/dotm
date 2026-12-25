disk :system, device: :runtime do
  gpt do
    partition :esp, size: "1GiB", type: :esp, label: "ESP" do
      filesystem :vfat, mountpoint: "/boot"
    end
    partition :root, size: "6GiB", label: "ROOT" do
      filesystem :btrfs do
        subvolume "@root", mountpoint: "/" do
          directory "var/lib/dotm511-system", mode: 0o700
        end
      end
    end
    partition :archive, size: :remaining, label: "DOTM511ARCHIVE" do
      filesystem :ext4, mountpoint: "/archive" do
        directory ".", owner: "dotm511owner", group: 0, mode: 0o770
        directory "jobs/ready", owner: "dotm511owner", group: 0, mode: 0o700
      end
    end
  end
end
