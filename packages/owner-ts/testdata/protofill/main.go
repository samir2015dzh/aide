// Command protofill prints, as JSON, each message of the owner role's protos filled in (every field set, lists and
// maps with two entries, a oneof's first member, scalars with presence set to their zero) and marshaled as Go
// marshals it (deterministic): test/proto.test.ts decodes and re-encodes each through the generated classes and
// expects the same bytes.
package main

import (
	"encoding/base64"
	"encoding/json"
	"os"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/reflect/protoregistry"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

func scalar(f protoreflect.FieldDescriptor, i int) protoreflect.Value {
	switch f.Kind() {
	case protoreflect.BoolKind:
		return protoreflect.ValueOfBool(true)
	case protoreflect.StringKind:
		return protoreflect.ValueOfString([]string{"héllo ✓", "b", "c"}[i])
	case protoreflect.BytesKind:
		return protoreflect.ValueOfBytes([]byte{0, 1, 2, byte(i), 255})
	case protoreflect.DoubleKind:
		return protoreflect.ValueOfFloat64([]float64{1.5, -2.25e10, 3}[i])
	case protoreflect.Int32Kind:
		return protoreflect.ValueOfInt32([]int32{-7, 2147483647, -2147483648}[i])
	case protoreflect.Int64Kind:
		return protoreflect.ValueOfInt64([]int64{-1, 1 << 52, -(1 << 40) - 3}[i])
	case protoreflect.Uint32Kind:
		return protoreflect.ValueOfUint32([]uint32{4294967295, 300, 1}[i])
	case protoreflect.Uint64Kind:
		return protoreflect.ValueOfUint64([]uint64{1<<53 - 1, 1 << 33, 5}[i])
	case protoreflect.EnumKind:
		vals := f.Enum().Values()
		return protoreflect.ValueOfEnum(vals.Get(vals.Len() - 1).Number())
	}
	panic("protofill: kind " + f.Kind().String())
}

func zero(f protoreflect.FieldDescriptor) protoreflect.Value {
	switch f.Kind() {
	case protoreflect.BoolKind:
		return protoreflect.ValueOfBool(false)
	case protoreflect.StringKind:
		return protoreflect.ValueOfString("")
	case protoreflect.BytesKind:
		return protoreflect.ValueOfBytes([]byte{})
	case protoreflect.DoubleKind:
		return protoreflect.ValueOfFloat64(0)
	case protoreflect.Int32Kind:
		return protoreflect.ValueOfInt32(0)
	case protoreflect.Int64Kind:
		return protoreflect.ValueOfInt64(0)
	case protoreflect.Uint32Kind:
		return protoreflect.ValueOfUint32(0)
	case protoreflect.Uint64Kind:
		return protoreflect.ValueOfUint64(0)
	case protoreflect.EnumKind:
		return protoreflect.ValueOfEnum(0)
	}
	panic("protofill: kind " + f.Kind().String())
}

func fill(m protoreflect.Message, depth int) {
	fs := m.Descriptor().Fields()
	for i := 0; i < fs.Len(); i++ {
		f := fs.Get(i)
		if od := f.ContainingOneof(); od != nil && !od.IsSynthetic() && od.Fields().Get(0) != f {
			continue
		}
		switch {
		case f.IsMap():
			mp := m.Mutable(f).Map()
			for j := 0; j < 2; j++ {
				k := scalar(f.MapKey(), j+1).MapKey()
				if f.MapValue().Message() != nil {
					if depth > 2 {
						continue
					}
					v := mp.NewValue()
					fill(v.Message(), depth+1)
					mp.Set(k, v)
				} else {
					mp.Set(k, scalar(f.MapValue(), j))
				}
			}
		case f.IsList():
			l := m.Mutable(f).List()
			for j := 0; j < 2; j++ {
				if f.Message() != nil {
					if depth > 2 {
						continue
					}
					v := l.NewElement()
					fill(v.Message(), depth+1)
					l.Append(v)
				} else {
					l.Append(scalar(f, j))
				}
			}
		case f.Message() != nil:
			if depth > 2 {
				continue
			}
			v := m.NewField(f)
			fill(v.Message(), depth+1)
			m.Set(f, v)
		case f.HasPresence():
			m.Set(f, zero(f))
		default:
			m.Set(f, scalar(f, 0))
		}
	}
}

func main() {
	out := map[string]string{}
	var walk func(protoreflect.MessageDescriptors)
	walk = func(ms protoreflect.MessageDescriptors) {
		for i := 0; i < ms.Len(); i++ {
			d := ms.Get(i)
			if d.IsMapEntry() {
				continue
			}
			mt, err := protoregistry.GlobalTypes.FindMessageByName(d.FullName())
			if err != nil {
				panic(err)
			}
			m := mt.New() // the generated type, marshaled as the Go servers marshal it
			fill(m, 0)
			b, err := proto.MarshalOptions{Deterministic: true}.Marshal(m.Interface())
			if err != nil {
				panic(err)
			}
			out[string(d.FullName())] = base64.StdEncoding.EncodeToString(b)
			walk(d.Messages())
		}
	}
	for _, fd := range []protoreflect.FileDescriptor{
		timestamppb.File_google_protobuf_timestamp_proto, identityv1.File_aide_identity_v1_identity_proto,
		sessionv1.File_aide_session_v1_session_proto, machinev1.File_aide_machine_v1_machine_proto,
		relayv1.File_aide_relay_v1_relay_proto, localv1.File_aide_local_v1_local_proto,
	} {
		walk(fd.Messages())
	}
	if err := json.NewEncoder(os.Stdout).Encode(out); err != nil {
		panic(err)
	}
}
